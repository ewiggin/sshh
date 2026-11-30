//! Helpers shared by the tests of the `app` modules.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::{App, Mode};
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
    app.entries.iter().map(|e| app.hosts[e.index].data.alias.as_str()).collect()
}
