//! TUI rendering.
//!
//! Layout (lazygit style): search, connection list and details on the left;
//! the embedded ssh session of the selected connection on the right.

mod detail;
mod dialogs;
mod footer;
mod list;
mod panes;

use std::collections::HashMap;

use ratatui::Frame;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::Span;
use ratatui::widgets::{Block, BorderType};

use super::app::{App, Focus, Mode, SessionKey, SessionState, help_lines};
use super::session::Session;
use detail::draw_detail;
use dialogs::{draw_confirm, draw_help, draw_layout_name, draw_themes};
use footer::draw_footer;
use list::{draw_list, draw_search};
use panes::{draw_columns, draw_pane};

// Only the 16 ANSI colors (plus the terminal's default foreground and
// background), so the UI follows the terminal theme (e.g. Omarchy themes,
// where color4 / blue is the primary accent). Other sshh themes turn them
// into RGB after drawing (`theme::Theme::apply`).
pub const ACCENT: Color = Color::Blue;
const MATCH: Color = Color::Yellow;
const TAG: Color = Color::Magenta;
const CONNECTED: Color = Color::Green;
const BROADCAST: Color = Color::Red;
/// Background of the selected row: color8 ("dim / inactive" in base16
/// themes); sshh themes turn it into a tint of the accent (`theme`).
pub const SELECTION: Color = Color::DarkGray;

/// The selected row: a background band that keeps the colors of its text,
/// bold while its pane has the focus.
fn selection(focused: bool) -> Style {
    let style = Style::new().bg(SELECTION);
    if focused { style.bold() } else { style }
}

/// Mark left of the selected row: the accent while its pane has the focus.
fn selection_mark(focused: bool) -> Span<'static> {
    if focused {
        "▌".fg(ACCENT)
    } else {
        " ".into()
    }
}

/// Below this width the list goes on top and the panes below it (lazygit's
/// portrait mode).
const PORTRAIT_WIDTH: u16 = 100;

pub fn draw(frame: &mut Frame, app: &mut App, sessions: &HashMap<SessionKey, Session>) {
    let [main, footer] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(frame.area());
    app.pane_areas.clear();
    if app.zoomed && !app.columns.is_empty() {
        // Only the active pane, on the whole screen.
        app.rows_area = Rect::default();
        app.search_area = Rect::default();
        app.detail_area = Rect::default();
        app.columns_area = main;
        draw_pane(
            frame,
            app,
            sessions,
            (app.active_column, app.active_row),
            main,
        );
    } else {
        app.portrait = main.width < PORTRAIT_WIDTH;
        let (search, list, detail, right) = if app.portrait {
            // Search on top, then the list and the details side by side, then
            // the panes.
            app.columns_room = 0;
            let top_height = (main.height * 2 / 5).max(10).min(main.height);
            let [top, right] =
                Layout::vertical([Constraint::Length(top_height), Constraint::Fill(1)]).areas(main);
            let [search, rest] =
                Layout::vertical([Constraint::Length(3), Constraint::Fill(1)]).areas(top);
            let [list, detail] =
                Layout::horizontal([Constraint::Percentage(55), Constraint::Fill(1)]).areas(rest);
            (search, list, detail, right)
        } else {
            // Like lazygit, the side takes a third of the width; every extra
            // column takes some of it (a quarter, a fifth…), down to a minimum.
            let min_width = (main.width * 24 / 100).clamp(24, 40).min(main.width);
            let share = main.width / (app.columns.len().max(1) as u16 + 2);
            let left_width = share.max(min_width);
            app.columns_room = main.width - min_width;
            let [left, right] =
                Layout::horizontal([Constraint::Length(left_width), Constraint::Fill(1)])
                    .areas(main);
            let [search, list, detail] = Layout::vertical([
                Constraint::Length(3),
                Constraint::Percentage(55),
                Constraint::Fill(1),
            ])
            .areas(left);
            (search, list, detail, right)
        };
        draw_search(frame, app, search);
        draw_list(frame, app, list);
        draw_detail(frame, app, detail);
        draw_columns(frame, app, sessions, right);
    }
    draw_footer(frame, app, footer);
    match &mut app.mode {
        Mode::Help(help) => draw_help(frame, help, &help_lines(&app.keymap)),
        Mode::Form(form) => form.render(frame),
        Mode::ConfirmDelete { alias } => draw_confirm(
            frame,
            vec![
                "Delete connection ".into(),
                alias.clone().bold(),
                "?".into(),
            ],
            "delete",
        ),
        Mode::ConfirmDeleteLayout { name } => draw_confirm(
            frame,
            vec!["Delete layout ".into(), name.clone().bold(), "?".into()],
            "delete",
        ),
        Mode::LayoutName { name, rename } => draw_layout_name(frame, name, rename.is_some()),
        Mode::ConfirmClose { alias, .. } => draw_confirm(
            frame,
            vec![
                "Close the session of ".into(),
                alias.clone().bold(),
                "?".into(),
            ],
            "close",
        ),
        Mode::ConfirmCloseAll { sessions } => draw_confirm(
            frame,
            vec![format!("Close {sessions} open session(s) and every pane?").into()],
            "close",
        ),
        Mode::ConfirmQuit { sessions } => draw_confirm(
            frame,
            vec![format!("Close {sessions} open session(s) and quit?").into()],
            "quit",
        ),
        Mode::Themes(picker) => draw_themes(frame, picker),
        _ => {}
    }
    app.theme.apply(frame.buffer_mut());
}

pub fn block(title: &str, focused: bool) -> Block<'_> {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(format!(" {title} "));
    if focused {
        block
            .border_style(Style::new().fg(ACCENT))
            .title_style(Style::new().bold())
    } else {
        block.border_style(Style::new().dim())
    }
}

fn pane_focused(app: &App, focus: Focus) -> bool {
    matches!(app.mode, Mode::Normal) && app.focus == focus
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let [area] = Layout::horizontal([Constraint::Length(width)])
        .flex(Flex::Center)
        .areas(area);
    let [area] = Layout::vertical([Constraint::Length(height)])
        .flex(Flex::Center)
        .areas(area);
    area
}

/// Text with the chars at `positions` highlighted.
fn highlighted<'a>(text: &'a str, positions: &[usize]) -> Vec<Span<'a>> {
    if positions.is_empty() {
        return vec![Span::raw(text)];
    }
    let hl = Style::new().fg(MATCH).bold();
    text.chars()
        .enumerate()
        .map(|(i, c)| {
            let span = Span::raw(c.to_string());
            if positions.contains(&i) {
                span.style(hl)
            } else {
                span
            }
        })
        .collect()
}

fn session_dot(state: Option<SessionState>) -> Span<'static> {
    match state {
        Some(SessionState::Alive) => "●".fg(CONNECTED),
        Some(SessionState::Ended) => "○".dim(),
        None => " ".into(),
    }
}
