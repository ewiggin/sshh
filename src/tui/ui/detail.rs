//! Details pane: the selected connection, tag or layout.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::{Line, Text};
use ratatui::widgets::{Paragraph, Wrap};

use super::{ACCENT, TAG, block, pane_focused, session_dot};
use crate::cli::{format_date, relative_time};
use crate::connect::shell_quote;
use crate::db;
use crate::model::{Host, HostData};
use crate::tui::app::{App, Focus, ListTab};

/// Details pane in the Layouts tab: the panes of the highlighted layout.
fn draw_layout_preview(frame: &mut Frame, app: &mut App, area: Rect) {
    let Some(layout) = app.selected_layout() else {
        frame.render_widget(block("Details", false), area);
        return;
    };
    let mut lines = Vec::new();
    for (c, panes) in layout.columns.iter().enumerate() {
        for (r, (id, sftp)) in panes.iter().enumerate() {
            let Some(host) = app.host(*id) else { continue };
            let number = match panes.len() {
                1 => (c + 1).to_string(),
                _ => format!("{}.{}", c + 1, r + 1),
            };
            lines.push(Line::from(vec![
                format!("{number:<4}").dim(),
                session_dot(app.host_session(host.id)),
                " ".into(),
                host.data.alias.clone().bold(),
                "  ".into(),
                if *sftp {
                    "sftp".to_string()
                } else {
                    host.data.target()
                }
                .dim(),
            ]));
        }
    }
    let noun = if lines.len() == 1 { "pane" } else { "panes" };
    let title = format!("{} · {} {noun}", layout.name, lines.len());
    let block = block(&title, pane_focused(app, Focus::Detail));
    let p = Paragraph::new(lines).block(block);
    let max_scroll = (p.line_count(area.width) as u16).saturating_sub(area.height);
    let scroll = app.detail_scroll.min(max_scroll);
    frame.render_widget(p.scroll((scroll, 0)), area);
    app.detail_scroll = scroll;
}

pub(super) fn tags_text(d: &HostData) -> String {
    d.tags
        .iter()
        .map(|t| format!("#{t}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn tags_line(host: &Host) -> Line<'static> {
    Line::from(
        host.data
            .tags
            .iter()
            .map(|t| format!("#{t} ").fg(TAG))
            .collect::<Vec<_>>(),
    )
}

pub(super) fn draw_detail(frame: &mut Frame, app: &mut App, area: Rect) {
    app.detail_area = area;
    match app.tab {
        ListTab::Connections => {}
        ListTab::Tags => return draw_tag_preview(frame, app, area),
        ListTab::Layouts => return draw_layout_preview(frame, app, area),
    }
    let block = block("Details", pane_focused(app, Focus::Detail));
    let Some(host) = app.selected_host() else {
        frame.render_widget(block, area);
        return;
    };
    let d = &host.data;
    let now = db::now();
    let field = |label: &'static str, value: String| {
        Line::from(vec![format!("{label:<9}").fg(ACCENT), value.into()])
    };

    let mut lines = vec![Line::from(
        d.name.clone().unwrap_or_else(|| d.alias.clone()).bold(),
    )];
    if let Some(desc) = &d.description {
        lines.push(Line::from(desc.clone().italic()));
    }
    lines.push(field("Target", d.target()));
    if let Some(identity) = &d.identity_file {
        lines.push(field("Identity", identity.clone()));
    }
    if let Some(jump) = &d.proxy_jump {
        lines.push(field("Jump", jump.clone()));
    }
    if let Some(tmux) = &d.tmux_session {
        lines.push(field("tmux", tmux.clone()));
    }
    for opt in &d.extra_options {
        lines.push(field("Option", format!("{} {}", opt.key, opt.value)));
    }
    if !d.tags.is_empty() {
        lines.push(tags_line(host));
    }
    let usage = match host.last_used {
        Some(t) => {
            let times = if host.use_count == 1 { "time" } else { "times" };
            format!("{} {times} · {}", host.use_count, relative_time(now - t))
        }
        None => "never".into(),
    };
    lines.push(field("Used", usage));
    lines.push(field("Created", format_date(host.created_at)));
    if let Some(notes) = &d.notes {
        lines.push(Line::default());
        lines.extend(Text::from(notes.as_str()).lines);
    }

    let p = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false });
    // Clamp the scroll so the pane never ends up empty.
    let max_scroll = (p.line_count(area.width) as u16).saturating_sub(area.height);
    let scroll = app.detail_scroll.min(max_scroll);
    frame.render_widget(p.scroll((scroll, 0)), area);
    app.detail_scroll = scroll;
}

/// Details pane in the Tags tab: the connections of the highlighted tag.
fn draw_tag_preview(frame: &mut Frame, app: &mut App, area: Rect) {
    let Some(tag) = app.selected_tag() else {
        frame.render_widget(block("Details", false), area);
        return;
    };
    let noun = if tag.count == 1 {
        "connection"
    } else {
        "connections"
    };
    let title = format!("#{} · {} {noun}", tag.name, tag.count);
    let lines: Vec<Line> = app
        .hosts
        .iter()
        .filter(|h| h.data.tags.contains(&tag.name))
        .map(|h| {
            Line::from(vec![
                session_dot(app.host_session(h.id)),
                " ".into(),
                h.data.alias.clone().bold(),
                "  ".into(),
                h.data.target().dim(),
            ])
        })
        .collect();
    let block = block(&title, pane_focused(app, Focus::Detail));
    let p = Paragraph::new(lines).block(block);
    let max_scroll = (p.line_count(area.width) as u16).saturating_sub(area.height);
    let scroll = app.detail_scroll.min(max_scroll);
    frame.render_widget(p.scroll((scroll, 0)), area);
    app.detail_scroll = scroll;
}

pub(super) fn history_lines(app: &App) -> Vec<Line<'static>> {
    if app.history.is_empty() {
        return Vec::new();
    }
    let now = db::now();
    let mut lines = vec![Line::from("Recent connections".bold().fg(ACCENT))];
    for entry in &app.history {
        let args: Vec<String> = entry.args.iter().map(|a| shell_quote(a)).collect();
        lines.push(Line::from(vec![
            format!("{:<12}", relative_time(now - entry.connected_at)).dim(),
            format!("sshh {}", args.join(" ")).into(),
        ]));
    }
    lines
}
