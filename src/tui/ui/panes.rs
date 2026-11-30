//! Right side: the terminal columns with the embedded sessions, or an
//! overview (logo and the selected connection) when there are none.

use std::collections::HashMap;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use tui_term::widget::{Cursor, PseudoTerminal};

use super::detail::history_lines;
use super::{ACCENT, BROADCAST, CONNECTED, block, pane_focused};
use crate::keys::{Action, Keymap};
use crate::model::Host;
use crate::tui::app::{
    App, Focus, MIN_COLUMN_WIDTH, Pane, SessionKey, SessionKind, SessionState, key_label,
};
use crate::tui::session::Session;

/// Right side: the terminal columns, or an overview of the selected
/// connection when no column is open.
pub(super) fn draw_columns(
    frame: &mut Frame,
    app: &mut App,
    sessions: &HashMap<SessionKey, Session>,
    area: Rect,
) {
    app.columns_area = area;
    if app.columns.is_empty() {
        draw_overview(frame, app, area);
        return;
    }
    // In portrait mode, or when the columns don't fit side by side, every
    // pane goes under the previous one.
    app.stacked =
        app.portrait || usize::from(area.width) < app.columns.len() * usize::from(MIN_COLUMN_WIDTH);
    if app.stacked {
        let panes: Vec<Pane> = app
            .columns
            .iter()
            .enumerate()
            .flat_map(|(c, panes)| (0..panes.len()).map(move |r| (c, r)))
            .collect();
        let rects = Layout::vertical(vec![Constraint::Fill(1); panes.len()]).split(area);
        for (pane, rect) in panes.into_iter().zip(rects.iter()) {
            draw_pane(frame, app, sessions, pane, *rect);
        }
        return;
    }
    let columns = Layout::horizontal(vec![Constraint::Fill(1); app.columns.len()]).split(area);
    for (c, column) in columns.iter().enumerate() {
        let panes =
            Layout::vertical(vec![Constraint::Fill(1); app.columns[c].len()]).split(*column);
        for (r, pane) in panes.iter().enumerate() {
            draw_pane(frame, app, sessions, (c, r), *pane);
        }
    }
}

/// Right side when no column is open: the logo and the selected connection's
/// actions and latest connections.
fn draw_overview(frame: &mut Frame, app: &App, area: Rect) {
    let host = app.selected_host();
    let title = match host {
        None => "sshh".to_string(),
        Some(host) => match app.host_session(host.id) {
            Some(SessionState::Alive) => {
                format!("{} — session running · Space shows it", host.data.alias)
            }
            Some(SessionState::Ended) => {
                format!("{} — session ended · Space reconnects", host.data.alias)
            }
            None => format!("{} — not connected", host.data.alias),
        },
    };
    let block = block(&title, false);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let (body, history) = match host {
        Some(host) => (overview_lines(host, &app.keymap), history_lines(app)),
        None if app.hosts.is_empty() => (
            vec![
                Line::from("No saved connections.".bold()),
                Line::default(),
                Line::from("Press 'a' to add one, or import your ~/.ssh/config"),
                Line::from("with `sshh import-ssh-config`."),
            ],
            Vec::new(),
        ),
        None => (
            vec![Line::from("No connection selected.".dim())],
            Vec::new(),
        ),
    };

    // When space is short the history goes first, then the logo.
    let logo = logo_lines();
    let height = usize::from(inner.height);
    let wide = inner.width >= 36;
    let fits = |lens: &[usize]| lens.iter().map(|n| n + 1).sum::<usize>() <= height;
    let (show_logo, show_history) = if wide && fits(&[logo.len(), body.len(), history.len()]) {
        (true, true)
    } else if wide && fits(&[logo.len(), body.len()]) {
        (true, false)
    } else {
        (false, true)
    };

    // The actions and the history are centred together so they line up.
    let mut info = body;
    if show_history && !history.is_empty() {
        info.push(Line::default());
        info.extend(history);
    }
    let mut lines = Vec::new();
    if show_logo {
        lines.extend(center_block(logo, inner.width));
        lines.push(Line::default());
    }
    lines.extend(center_block(info, inner.width));
    let top = inner.height.saturating_sub(lines.len() as u16) / 2;
    let area = Rect {
        y: inner.y + top,
        height: inner.height - top,
        ..inner
    };
    frame.render_widget(Paragraph::new(lines), area);
}

/// "SSHH" in the figlet "ANSI Shadow" font.
const WORDMARK: [&str; 6] = [
    "███████╗███████╗██╗  ██╗██╗  ██╗",
    "██╔════╝██╔════╝██║  ██║██║  ██║",
    "███████╗███████╗███████║███████║",
    "╚════██║╚════██║██╔══██║██╔══██║",
    "███████║███████║██║  ██║██║  ██║",
    "╚══════╝╚══════╝╚═╝  ╚═╝╚═╝  ╚═╝",
];

const TAGLINE: &str = "ssh connection manager";

/// The logo: the wordmark in a cyan → blue → magenta gradient (taken from the
/// terminal theme) and the tagline.
fn logo_lines() -> Vec<Line<'static>> {
    let gradient = [
        Color::LightCyan,
        Color::Cyan,
        Color::LightBlue,
        Color::Blue,
        Color::LightMagenta,
        Color::Magenta,
    ];
    let mut lines: Vec<Line> = WORDMARK
        .iter()
        .zip(gradient)
        .map(|(row, color)| Line::from(row.fg(color)))
        .collect();
    let width = WORDMARK[0].chars().count();
    let pad = (width - TAGLINE.len()) / 2;
    lines.push(Line::default());
    lines.push(Line::from(format!("{}{TAGLINE}", " ".repeat(pad)).dim()));
    lines
}

/// Indents `lines` so that they are centred as a block in `width` columns
/// (centring each line on its own would distort ASCII art).
fn center_block(lines: Vec<Line<'static>>, width: u16) -> Vec<Line<'static>> {
    let block_width = lines.iter().map(Line::width).max().unwrap_or(0);
    let pad = usize::from(width).saturating_sub(block_width) / 2;
    lines
        .into_iter()
        .map(|mut line| {
            line.spans.insert(0, Span::raw(" ".repeat(pad)));
            line
        })
        .collect()
}

/// One pane of the terminal columns: the session it shows.
pub(super) fn draw_pane(
    frame: &mut Frame,
    app: &mut App,
    sessions: &HashMap<SessionKey, Session>,
    (column, row): Pane,
    area: Rect,
) {
    app.pane_areas
        .push(((column, row), Block::bordered().inner(area)));
    let focused =
        pane_focused(app, Focus::Terminal) && (column, row) == (app.active_column, app.active_row);
    let key = app.columns[column][row];
    let Some(host) = app.host(key.host) else {
        return;
    };
    // "2" for a column with a single pane, "2.1", "2.2"… when they are stacked.
    let number = match app.columns[column].len() {
        1 => (column + 1).to_string(),
        _ => format!("{}.{}", column + 1, row + 1),
    };
    // ssh columns show the target; sftp ones say so.
    let what = match key.kind {
        SessionKind::Ssh => host.data.target(),
        SessionKind::Sftp => "sftp".to_string(),
    };

    let Some(session) = sessions.get(&key) else {
        let title = format!(
            "{number} {} — {what} · no session · Enter connects",
            host.data.alias
        );
        let text = vec![
            Line::default(),
            Line::from(vec!["  ".into(), host.data.target().bold()]),
        ];
        frame.render_widget(Paragraph::new(text).block(block(&title, focused)), area);
        return;
    };

    let parser = session.parser();
    let screen = parser.screen();
    let copy = session.copy_mode();
    let mut title = match (copy, session.exit()) {
        (Some(copy), _) => {
            let mut title = format!(
                "{number} {} — history {}/{}",
                host.data.alias,
                copy.cursor + 1,
                copy.total()
            );
            if let Some(prompt) = &copy.prompt {
                title.push_str(&format!(" · /{prompt}█"));
            } else if let Some(message) = &copy.message {
                title.push_str(&format!(" · {message}"));
            }
            title
        }
        (None, None) => format!("{number} ● {} — {what}", host.data.alias),
        (None, Some(exit)) => format!(
            "{number} {} — {what} · {exit} · Enter reconnects",
            host.data.alias
        ),
    };
    if copy.is_none() && screen.scrollback() > 0 {
        title.push_str(&format!(" · scrolled back {}", screen.scrollback()));
    }
    if app.zoomed {
        title.push_str(&format!(
            " · full screen ({})",
            app.keymap.first(Action::Zoom)
        ));
    }
    // Broadcast: mark every pane that gets what is typed in the active one.
    let receiving = app.broadcast
        && copy.is_none()
        && session.exit().is_none()
        && app
            .active_key()
            .is_some_and(|active| app.input_targets(active).contains(&key));
    if receiving {
        title.push_str(" · BROADCAST");
    }
    let mut block = block(&title, focused);
    if session.exit().is_none() {
        let style = Style::new().fg(CONNECTED);
        block = block.title_style(if focused { style.bold() } else { style });
    }
    if receiving {
        let style = Style::new().fg(BROADCAST);
        block = block.border_style(if focused { style.bold() } else { style });
    }
    let show_cursor = focused
        && copy.is_none()
        && session.exit().is_none()
        && !screen.hide_cursor()
        && screen.scrollback() == 0;
    let terminal = PseudoTerminal::new(screen)
        .block(block)
        .cursor(Cursor::default().visibility(show_cursor));
    frame.render_widget(terminal, area);

    // Text selected with the mouse.
    if let Some(selection) = app.selection.filter(|s| s.key == key) {
        let inner = Block::bordered().inner(area);
        for row in 0..inner.height {
            if let Some((from, to)) = selection.columns(row, inner.width) {
                let rect = Rect {
                    x: inner.x + from,
                    y: inner.y + row,
                    width: to - from,
                    height: 1,
                };
                frame
                    .buffer_mut()
                    .set_style(rect, Style::new().add_modifier(Modifier::REVERSED));
            }
        }
    }

    // History mode: highlight the cursor line or the selection.
    if let Some(copy) = copy {
        let inner = Block::bordered().inner(area);
        let top = copy.top(screen.scrollback());
        let (from, to) = copy.selected();
        for row in 0..inner.height {
            let line = top + usize::from(row);
            if (from..=to).contains(&line) {
                let rect = Rect {
                    y: inner.y + row,
                    height: 1,
                    ..inner
                };
                frame
                    .buffer_mut()
                    .set_style(rect, Style::new().add_modifier(Modifier::REVERSED));
            }
        }
    }
}

fn overview_lines(host: &Host, keymap: &Keymap) -> Vec<Line<'static>> {
    let key = |k: &str, desc: &'static str| {
        Line::from(vec![format!("{k:<7}").fg(ACCENT).bold(), desc.into()])
    };
    vec![
        Line::from(vec![
            host.data.alias.clone().bold(),
            " — ".dim(),
            host.data.target().into(),
        ]),
        Line::default(),
        key("Space", "open a session here"),
        key(&key_label(keymap, "Alt-v"), "open it in a new column"),
        key("f", "full-screen ssh"),
        key("s", "sftp in a new column"),
        key("c", "install your public key (ssh-copy-id)"),
        key("Enter", "edit (also e)"),
    ]
}
