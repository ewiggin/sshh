//! Helpers shared by the tests of the `app` modules.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::{App, Mode, SessionKey, SessionState};
use crate::db::Layout;
use crate::model::{Host, HostData};

pub(super) fn host(id: i64, alias: &str, name: &str, tags: &[&str]) -> Host {
    Host {
        id,
        data: HostData {
            alias: alias.into(),
            hostname: format!("{alias}.example.com"),
            name: (!name.is_empty()).then(|| name.into()),
            tags: tags.iter().map(|t| t.to_string()).collect(),
            ..Default::default()
        },
        created_at: 0,
        updated_at: 0,
        last_used: None,
        use_count: 0,
    }
}

/// Sorted by last use: web1, db1, dev.
pub(super) fn app() -> App {
    let mut hosts = vec![
        host(1, "web1", "Web production", &["prod", "web"]),
        host(2, "db1", "Database", &["prod", "db"]),
        host(3, "dev", "", &["dev"]),
    ];
    for (host, t) in hosts.iter_mut().zip([30, 20, 10]) {
        host.last_used = Some(t);
    }
    App::new(hosts)
}

pub(super) fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

pub(super) fn ch(c: char) -> KeyEvent {
    key(KeyCode::Char(c))
}

pub(super) fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

pub(super) fn type_query(app: &mut App, q: &str) {
    if !matches!(app.mode, Mode::Search) {
        app.on_key(ch('/'));
    }
    for c in q.chars() {
        app.on_key(ch(c));
    }
}

pub(super) fn aliases(app: &App) -> Vec<&str> {
    app.entries
        .iter()
        .map(|e| app.hosts[e.index].data.alias.as_str())
        .collect()
}

/// App with a live session on db1 (selected) and an ended one on dev.
pub(super) fn app_with_sessions() -> App {
    let mut app = app();
    app.sessions.insert(SessionKey::ssh(2), SessionState::Alive);
    app.sessions.insert(SessionKey::ssh(3), SessionState::Ended);
    app.on_key(ch('j'));
    app
}

pub(super) fn alt(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::ALT)
}

/// Columns [db1, dev] with the second one active.
pub(super) fn app_with_two_columns() -> App {
    let mut app = app_with_sessions();
    app.on_key(ch(' '));
    app.on_key(alt('h'));
    app.on_key(ch('j'));
    app.on_key(alt('v'));
    app.request = None;
    app
}

pub(super) fn names(aliases: &[&str]) -> Vec<String> {
    aliases.iter().map(|a| a.to_string()).collect()
}

/// One string per column; stacked panes are joined with "/" (top first).
pub(super) fn columns(app: &App) -> Vec<String> {
    app.columns
        .iter()
        .map(|panes| {
            let aliases: Vec<&str> = panes
                .iter()
                .map(|k| app.host(k.host).unwrap().data.alias.as_str())
                .collect();
            aliases.join("/")
        })
        .collect()
}

/// Layout 'ops': columns [web1, db1 (sftp)], [99] and [dev].
pub(super) fn layout() -> Layout {
    // Connection 99 no longer exists.
    Layout {
        name: "ops".into(),
        columns: vec![
            vec![(1, false), (2, true)],
            vec![(99, false)],
            vec![(3, false)],
        ],
        default: false,
    }
}
