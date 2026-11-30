//! Footer: status message or the key hints of the current mode.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Stylize};
use ratatui::text::{Line, Span};

use super::{ACCENT, BROADCAST};
use crate::keys::Action;
use crate::tui::app::{App, Focus, ListTab, Mode, SessionState, key_label};

pub(super) fn draw_footer(frame: &mut Frame, app: &App, mut area: Rect) {
    if app.broadcast {
        // Always visible, even over a status message.
        let badge = format!(
            " BROADCAST · {} stops ",
            app.keymap.first(Action::Broadcast)
        );
        let [left, rest] = Layout::horizontal([
            Constraint::Length(badge.chars().count() as u16),
            Constraint::Fill(1),
        ])
        .areas(area);
        frame.render_widget(Line::from(badge.fg(BROADCAST).bold().reversed()), left);
        area = rest;
    }
    if let Some(status) = &app.status {
        let color = if status.error {
            Color::Red
        } else {
            Color::Green
        };
        frame.render_widget(Line::from(format!(" {}", status.text)).fg(color), area);
        return;
    }
    let active = app
        .active_key()
        .and_then(|key| app.sessions.get(&key).copied());
    let keys: &[(&str, &str)] = match (&app.mode, app.focus, active) {
        (Mode::Search, ..) => &[
            ("", "type to filter"),
            ("↑↓ Ctrl-j/k", "move"),
            ("Enter/Esc", "back to list"),
        ],
        (_, Focus::Terminal, Some(_))
            if app
                .active_key()
                .is_some_and(|key| app.history_sessions.contains(&key)) =>
        {
            &[
                ("j/k", "move"),
                ("/", "search"),
                ("n/N", "prev/next match"),
                ("v", "select lines"),
                ("y", "copy"),
                ("q/Esc", "exit"),
            ]
        }
        (_, Focus::Terminal, Some(SessionState::Alive)) => &[
            ("Alt-hjkl", "move"),
            ("Alt-v/-", "split"),
            ("Alt-J/K", "stack"),
            ("Alt-w", "close"),
            ("Alt-f", "full screen"),
            ("Alt-s", "history"),
            ("Alt-a", "broadcast"),
            ("Alt-n/p", "session"),
            ("", "other keys go to ssh"),
        ],
        (_, Focus::Terminal, _) => &[
            ("Enter", "connect"),
            ("Esc Alt-h", "back"),
            ("Alt-w", "close pane"),
        ],
        (_, Focus::Detail, _) => &[
            ("j/k", "scroll"),
            ("Tab/S-Tab", "next/prev pane"),
            ("Esc", "list"),
            ("q", "quit"),
        ],
        (
            Mode::LayoutName {
                rename: Some(_), ..
            },
            ..,
        ) => &[("", "type the new name of the layout")],
        (Mode::LayoutName { .. }, ..) => &[("", "an existing name replaces that layout")],
        _ if app.tab == ListTab::Layouts => &[
            ("Space", "open layout"),
            ("a", "save panes as layout"),
            ("r", "rename"),
            ("*", "open at startup"),
            ("dd", "delete"),
            ("j/k", "move"),
            ("[ ]", "tabs"),
            ("Esc", "connections"),
            ("?", "help"),
            ("q", "quit"),
        ],
        _ if app.tab == ListTab::Tags => &[
            ("Space", "filter by tag"),
            ("Alt-v", "open all in panes"),
            ("j/k", "move"),
            ("[ ]", "tabs"),
            ("Esc", "connections"),
            ("?", "help"),
            ("q", "quit"),
        ],
        _ => &[
            ("Space", "connect"),
            ("Alt-v/-", "split"),
            ("Alt-l", "panes"),
            ("/", "search"),
            ("a", "add"),
            ("Enter/e", "edit"),
            ("[ ]", "tags/layouts"),
            ("x", "close session"),
            ("f", "full screen"),
            ("?", "help"),
            ("q", "quit"),
        ],
    };
    let mut spans: Vec<Span> = keys
        .iter()
        .flat_map(|(k, desc)| {
            [
                format!(" {} ", key_label(&app.keymap, k)).fg(ACCENT).bold(),
                format!("{desc} ").dim(),
            ]
        })
        .collect();
    if let Some(c) = app.pending {
        spans.insert(0, format!(" {c}… ").fg(Color::Yellow).bold());
    }
    frame.render_widget(Line::from(spans), area);
}
