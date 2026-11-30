//! Dialogs over the screen: confirmations, the layout name prompt, the help
//! and the theme picker.

use ratatui::Frame;
use ratatui::layout::Constraint;
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Clear, HighlightSpacing, Paragraph, Row, Table, TableState};

use super::{ACCENT, block, centered, highlighted, selection, selection_mark};
use crate::tui::app::{HELP, HelpState, ThemePicker};

/// Theme picker: the themes, the highlighted one already applied.
pub(super) fn draw_themes(frame: &mut Frame, picker: &ThemePicker) {
    let rows = picker.themes.iter().map(|(theme, user)| {
        Row::new([
            Cell::from(theme.name.clone()),
            Cell::from(
                Line::from(if *user { "user" } else { "" })
                    .right_aligned()
                    .dim(),
            ),
        ])
    });
    let height = (picker.themes.len() as u16 + 2).min(frame.area().height);
    let area = centered(frame.area(), 40, height);
    frame.render_widget(Clear, area);
    let block = block("Theme", true)
        .title_bottom(Line::from(" Enter save · Esc cancel ".dim()).right_aligned());
    let table = Table::new(rows, [Constraint::Fill(1), Constraint::Length(5)])
        .block(block)
        .row_highlight_style(selection(true))
        .highlight_symbol(selection_mark(true))
        .highlight_spacing(HighlightSpacing::Always);
    let mut state = TableState::default().with_selected(Some(picker.selected));
    frame.render_stateful_widget(table, area, &mut state);
}

pub(super) fn draw_confirm(frame: &mut Frame, question: Vec<Span<'_>>, action: &str) {
    let lines = vec![
        Line::from(question),
        Line::default(),
        Line::from(vec![
            " y ".fg(Color::Red).bold(),
            format!("{action}   ").dim(),
            " any other key ".fg(ACCENT).bold(),
            "cancel".dim(),
        ]),
    ];
    let area = centered(frame.area(), 56, 5);
    frame.render_widget(Clear, area);
    let block = block("Confirm", true).border_style(Style::new().fg(Color::Red));
    frame.render_widget(Paragraph::new(lines).centered().block(block), area);
}

/// Prompt for the name of the layout to save, or the new name of one.
pub(super) fn draw_layout_name(frame: &mut Frame, name: &str, rename: bool) {
    let area = centered(frame.area(), 56, 3);
    frame.render_widget(Clear, area);
    let (title, action) = if rename {
        ("Rename the layout", "rename")
    } else {
        ("Save the panes as layout", "save")
    };
    let block = block(title, true)
        .title_bottom(Line::from(format!(" Enter {action} · Esc cancel ").dim()).right_aligned());
    frame.render_widget(Paragraph::new(format!(" {name}█")).block(block), area);
}

/// The help, scrollable, with the matches of its search highlighted.
pub(super) fn draw_help(frame: &mut Frame, help: &mut HelpState, help_lines: &[(String, &str)]) {
    let area = centered(
        frame.area(),
        74,
        (HELP.len() as u16 + 2).min(frame.area().height),
    );
    help.height = usize::from(area.height.saturating_sub(2));
    help.clamp_scroll();
    let current = help.current_line();
    let lines: Vec<Line> = help_lines
        .iter()
        .enumerate()
        .skip(help.scroll)
        .take(help.height)
        .map(|(i, (k, desc))| {
            let (key_hl, desc_hl) = help.highlights(i);
            // At least one space: remapped keys can be longer than the column.
            let key = format!("{k:<16} ");
            let mut spans = vec![Span::raw(" ")];
            // The key keeps its color; the matched chars take the match color.
            let base = Style::new().fg(ACCENT).bold();
            spans.extend(
                highlighted(&key, key_hl)
                    .into_iter()
                    .map(|s| Span::styled(s.content.into_owned(), base.patch(s.style))),
            );
            spans.extend(highlighted(desc, desc_hl));
            let line = Line::from(spans);
            if current == Some(i) {
                line.style(selection(true))
            } else {
                line
            }
        })
        .collect();
    let mut title = "Help".to_string();
    if help.typing {
        title.push_str(&format!(" · /{}█", help.query));
    } else if !help.query.is_empty() {
        title.push_str(&format!(" · /{}", help.query));
    }
    if !help.query.is_empty() {
        match help.current {
            Some(c) => title.push_str(&format!(" {}/{}", c + 1, help.matches.len())),
            None => title.push_str(" · no matches"),
        }
    }
    let hints = if help.typing {
        " Enter keep · Esc cancel "
    } else {
        " / search · n/N · j/k scroll · Esc "
    };
    let block = block(&title, true).title_bottom(Line::from(hints.dim()).right_aligned());
    frame.render_widget(Clear, area);
    frame.render_widget(Paragraph::new(lines).block(block), area);
}
