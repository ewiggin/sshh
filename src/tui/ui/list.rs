//! Left side: the search box and the list pane with its tabs (connections,
//! tags, layouts).

use ratatui::Frame;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Cell, HighlightSpacing, Paragraph, Row, Table, Wrap};

use super::detail::tags_text;
use super::{
    ACCENT, MATCH, TAG, block, highlighted, pane_focused, selection, selection_mark, session_dot,
};
use crate::cli::short_age;
use crate::db;
use crate::tui::app::{App, Focus, ListTab, Mode, SessionState};

pub(super) fn draw_search(frame: &mut Frame, app: &mut App, area: Rect) {
    app.search_area = area;
    let searching = matches!(app.mode, Mode::Search);
    let content = if app.query.is_empty() && !searching {
        Line::from("/ search · #tag".dim())
    } else {
        Line::from(app.query.as_str())
    };
    let block = block("Search", searching);
    let inner = block.inner(area);
    frame.render_widget(Paragraph::new(content).block(block), area);
    if searching {
        let x = inner.x + (app.query.chars().count() as u16).min(inner.width.saturating_sub(1));
        frame.set_cursor_position((x, inner.y));
    }
}

/// Bordered block for the list pane with its tabs as the title; records where
/// each tab was drawn so it can be clicked.
fn list_block(app: &mut App, area: Rect) -> Block<'static> {
    let focused = pane_focused(app, Focus::List);
    let titles = |counts: bool| {
        ListTab::ALL.map(|tab| {
            let text = match tab {
                ListTab::Connections if counts || tab == app.tab => {
                    format!(" Connections {}/{} ", app.entries.len(), app.hosts.len())
                }
                ListTab::Connections => " Connections ".to_string(),
                ListTab::Tags if counts || tab == app.tab => format!(" Tags {} ", app.tags.len()),
                ListTab::Tags => " Tags ".to_string(),
                ListTab::Layouts if counts || tab == app.tab => {
                    format!(" Layouts {} ", app.layouts.len())
                }
                ListTab::Layouts => " Layouts ".to_string(),
            };
            (tab, text)
        })
    };
    // In a narrow pane only the active tab shows its count.
    let width = |tabs: &[(ListTab, String)]| {
        tabs.iter()
            .map(|(_, t)| t.chars().count() + 1)
            .sum::<usize>()
    };
    let mut tabs = titles(true);
    if width(&tabs) > usize::from(area.width) {
        tabs = titles(false);
    }
    let mut spans = Vec::new();
    let mut x = area.x + 1;
    app.tab_areas.clear();
    for (i, (tab, text)) in tabs.into_iter().enumerate() {
        if i > 0 {
            spans.push("·".dim());
            x += 1;
        }
        let width = text.chars().count() as u16;
        app.tab_areas.push((tab, Rect::new(x, area.y, width, 1)));
        x += width;
        let style = match (tab == app.tab, focused) {
            (true, true) => Style::new().fg(ACCENT).bold(),
            (true, false) => Style::new().bold(),
            (false, _) => Style::new().dim(),
        };
        spans.push(Span::styled(text, style));
    }
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(Line::from(spans));
    if app.tab == ListTab::Connections {
        // On the bottom border: the top one is for the tabs.
        block =
            block.title_bottom(Line::from(format!(" {} ", app.sort.label()).dim()).right_aligned());
    }
    if focused {
        block.border_style(Style::new().fg(ACCENT))
    } else {
        block.border_style(Style::new().dim())
    }
}

pub(super) fn draw_list(frame: &mut Frame, app: &mut App, area: Rect) {
    let focused = pane_focused(app, Focus::List);
    let block = list_block(app, area);
    app.rows_area = block.inner(area);
    match app.tab {
        ListTab::Connections => {}
        ListTab::Tags => return draw_tags(frame, app, block, area),
        ListTab::Layouts => return draw_layouts(frame, app, block, area),
    }

    if app.entries.is_empty() {
        let msg = if app.hosts.is_empty() {
            "No connections yet.\nPress 'a' to add one."
        } else {
            "No results."
        };
        let p = Paragraph::new(msg)
            .dim()
            .centered()
            .wrap(Wrap { trim: false });
        let [middle] = Layout::vertical([Constraint::Length(2)])
            .flex(Flex::Center)
            .areas(app.rows_area);
        frame.render_widget(block, area);
        frame.render_widget(p, middle);
        return;
    }

    // Computed first, so the rows below only borrow fields of `app`, not `app`.
    let states: Vec<Option<SessionState>> = app
        .entries
        .iter()
        .map(|e| app.host_session(app.hosts[e.index].id))
        .collect();
    let now = db::now();
    let rows = app.entries.iter().zip(states).map(|(e, state)| {
        let host = &app.hosts[e.index];
        let d = &host.data;
        // Time since the last connection, like lazygit's branch recency;
        // not needed while a session is alive.
        let age = match (state, host.last_used) {
            (Some(SessionState::Alive), _) | (_, None) => String::new(),
            (_, Some(t)) => short_age(now - t),
        };
        let mut spans = highlighted(&d.alias, &e.alias_hl);
        if d.pinned {
            spans.push(" ★".fg(MATCH));
        }
        if let Some(name) = &d.name {
            spans.push(Span::raw("  "));
            spans.extend(highlighted(name, &e.name_hl).into_iter().map(|s| s.dim()));
        }
        if !d.tags.is_empty() {
            spans.push(Span::raw("  "));
            spans.push(tags_text(d).fg(TAG).dim());
        }
        Row::new([
            Cell::from(session_dot(state)),
            Cell::from(Line::from(age).right_aligned().dim()),
            Cell::from(Line::from(spans)),
        ])
    });
    let table = Table::new(
        rows,
        [
            Constraint::Length(1),
            Constraint::Length(3),
            Constraint::Fill(1),
        ],
    )
    .block(block)
    .column_spacing(1)
    .row_highlight_style(selection(focused))
    .highlight_symbol(selection_mark(focused))
    .highlight_spacing(HighlightSpacing::Always);
    frame.render_stateful_widget(table, area, &mut app.table);
}

/// The Tags tab: every tag with its number of connections.
fn draw_tags(frame: &mut Frame, app: &mut App, block: Block<'static>, area: Rect) {
    let focused = pane_focused(app, Focus::List);
    if app.tags.is_empty() {
        let p = Paragraph::new("No tags yet.\nAdd them with 't'.")
            .dim()
            .centered();
        let [middle] = Layout::vertical([Constraint::Length(2)])
            .flex(Flex::Center)
            .areas(app.rows_area);
        frame.render_widget(block, area);
        frame.render_widget(p, middle);
        return;
    }
    let rows = app.tags.iter().map(|t| {
        Row::new([
            Cell::from(format!("#{}", t.name).fg(TAG)),
            Cell::from(Line::from(t.count.to_string()).right_aligned().dim()),
        ])
    });
    let table = Table::new(rows, [Constraint::Fill(1), Constraint::Length(5)])
        .block(block)
        .row_highlight_style(selection(focused))
        .highlight_symbol(selection_mark(focused))
        .highlight_spacing(HighlightSpacing::Always);
    frame.render_stateful_widget(table, area, &mut app.tag_table);
}

/// The Layouts tab: every saved layout with its number of panes.
fn draw_layouts(frame: &mut Frame, app: &mut App, block: Block<'static>, area: Rect) {
    let focused = pane_focused(app, Focus::List);
    if app.layouts.is_empty() {
        let p = Paragraph::new("No layouts yet.\nOpen some panes and press 'a'.")
            .dim()
            .centered();
        let [middle] = Layout::vertical([Constraint::Length(2)])
            .flex(Flex::Center)
            .areas(app.rows_area);
        frame.render_widget(block, area);
        frame.render_widget(p, middle);
        return;
    }
    let rows = app.layouts.iter().map(|l| {
        let panes: usize = l.columns.iter().map(Vec::len).sum();
        // ★ = the layout opened when sshh starts.
        let name = if l.default {
            Line::from(vec![l.name.clone().into(), " ★".fg(MATCH)])
        } else {
            Line::from(l.name.clone())
        };
        Row::new([
            Cell::from(name),
            Cell::from(Line::from(panes.to_string()).right_aligned().dim()),
        ])
    });
    let table = Table::new(rows, [Constraint::Fill(1), Constraint::Length(5)])
        .block(block)
        .row_highlight_style(selection(focused))
        .highlight_symbol(selection_mark(focused))
        .highlight_spacing(HighlightSpacing::Always);
    frame.render_stateful_widget(table, area, &mut app.layout_table);
}
