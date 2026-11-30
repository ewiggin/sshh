//! TUI state and event handling (no dependency on a real terminal).
//!
//! Side-effecting operations (database, clipboard, $EDITOR, ssh sessions)
//! don't happen here: they are left in `request` and run by the main loop.
//!
//! `App` and its state live here; each submodule adds an `impl App` block for
//! one area: `list` (filtering, search box), `sort`, `tabs` / `tags` /
//! `layouts` (the list pane's tabs), `panes` (terminal columns), `actions`
//! (connection actions, form, confirmations), `keys` (keyboard dispatch),
//! `mouse`, `help` and `themes`. `types` holds what the main loop shares.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use nucleo_matcher::{Config, Matcher};
use ratatui::layout::Rect;
use ratatui::widgets::TableState;

use super::form::Form;
use crate::db::{HistoryEntry, Layout};
use crate::keys::Keymap;
use crate::model::Host;
use crate::theme::Theme;

mod actions;
mod help;
mod keys;
mod layouts;
mod list;
mod mouse;
mod panes;
mod sort;
mod tabs;
mod tags;
#[cfg(test)]
mod test_support;
mod themes;
mod types;

pub use help::{HELP, HelpState, help_lines, key_label};
pub use list::Entry;
pub use mouse::MouseSelection;
pub use panes::MIN_COLUMN_WIDTH;
pub use sort::SortOrder;
pub use tabs::ListTab;
pub use tags::TagEntry;
pub use themes::ThemePicker;
pub use types::{External, Pane, Request, SessionKey, SessionKind, SessionState};

/// How the TUI ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Quit,
}

/// Footer message; cleared on the next key press.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub text: String,
    pub error: bool,
}

pub enum Mode {
    Normal,
    Search,
    Help(HelpState),
    Form(Box<Form>),
    ConfirmDelete {
        alias: String,
    },
    /// Typing the name to save the panes under, or the new name of the
    /// layout `rename`.
    LayoutName {
        name: String,
        rename: Option<String>,
    },
    ConfirmDeleteLayout {
        name: String,
    },
    ConfirmClose {
        id: i64,
        alias: String,
    },
    ConfirmQuit {
        sessions: usize,
    },
    /// Close every session (`sessions` of them are alive).
    ConfirmCloseAll {
        sessions: usize,
    },
    Themes(ThemePicker),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Focus {
    #[default]
    List,
    Detail,
    /// The active terminal column: keys go to its ssh session.
    Terminal,
}

pub struct App {
    pub hosts: Vec<Host>,
    pub entries: Vec<Entry>,
    pub query: String,
    pub mode: Mode,
    pub focus: Focus,
    pub sort: SortOrder,
    pub tab: ListTab,
    /// Every tag in use, alphabetically, for the Tags tab.
    pub tags: Vec<TagEntry>,
    pub tag_table: TableState,
    /// Saved layouts, by name, for the Layouts tab (loaded by the main loop).
    pub layouts: Vec<Layout>,
    pub layout_table: TableState,
    /// Where each tab title was drawn (for the mouse).
    pub tab_areas: Vec<(ListTab, Rect)>,
    pub table: TableState,
    pub detail_scroll: u16,
    /// First key of a two-key shortcut (`gg`, `dd`, `yy`).
    pub pending: Option<char>,
    pub status: Option<Status>,
    pub request: Option<Request>,
    pub outcome: Option<Outcome>,
    /// Latest connections of `history_for` (loaded by the main loop).
    pub history: Vec<HistoryEntry>,
    pub history_for: Option<i64>,
    /// Embedded sessions by connection id (kept in sync by the main loop).
    pub sessions: HashMap<SessionKey, SessionState>,
    /// Sessions whose program asked for mouse events (kept in sync by the
    /// main loop).
    pub mouse_sessions: HashSet<SessionKey>,
    /// Sessions in history mode (kept in sync by the main loop).
    pub history_sessions: HashSet<SessionKey>,
    /// Text being (or just) selected with the mouse in a pane.
    pub selection: Option<MouseSelection>,
    /// Terminal columns, left to right; each one is a stack of panes (sessions),
    /// top to bottom.
    pub columns: Vec<Vec<SessionKey>>,
    pub active_column: usize,
    /// Active pane inside the active column.
    pub active_row: usize,
    /// The active column takes the whole screen.
    pub zoomed: bool,
    /// Keys typed in a pane also go to the other visible panes (Alt-a).
    pub broadcast: bool,
    /// Areas from the last render (for the mouse and to size sessions).
    pub rows_area: Rect,
    pub search_area: Rect,
    pub detail_area: Rect,
    /// Whole area for the terminal columns.
    pub columns_area: Rect,
    /// Widest the columns can get, with the list at its minimum width (0
    /// until the first render, or in portrait mode).
    pub columns_room: u16,
    /// Inner area of every visible pane, by (column, row).
    pub pane_areas: Vec<(Pane, Rect)>,
    /// Narrow screen: the list on top and the panes below it, one under the
    /// other (set by the render).
    pub portrait: bool,
    /// The panes are drawn one under the other (portrait, or the columns
    /// don't fit side by side), so Alt-j/k go through all of them.
    pub stacked: bool,
    /// Colors applied after drawing (loaded by the main loop).
    pub theme: Theme,
    /// Pane shortcuts (loaded by the main loop from config.toml).
    pub keymap: Keymap,
    matcher: Matcher,
    last_click: Option<(usize, Instant)>,
}

impl App {
    pub fn new(hosts: Vec<Host>) -> Self {
        let mut app = Self {
            hosts,
            entries: Vec::new(),
            query: String::new(),
            mode: Mode::Normal,
            focus: Focus::List,
            sort: SortOrder::default(),
            tab: ListTab::default(),
            tags: Vec::new(),
            tag_table: TableState::default(),
            layouts: Vec::new(),
            layout_table: TableState::default(),
            tab_areas: Vec::new(),
            table: TableState::default(),
            detail_scroll: 0,
            pending: None,
            status: None,
            request: None,
            outcome: None,
            history: Vec::new(),
            history_for: None,
            sessions: HashMap::new(),
            mouse_sessions: HashSet::new(),
            history_sessions: HashSet::new(),
            selection: None,
            columns: Vec::new(),
            active_column: 0,
            active_row: 0,
            zoomed: false,
            broadcast: false,
            rows_area: Rect::default(),
            search_area: Rect::default(),
            detail_area: Rect::default(),
            columns_area: Rect::default(),
            columns_room: 0,
            portrait: false,
            stacked: false,
            theme: Theme::terminal(),
            keymap: Keymap::default(),
            pane_areas: Vec::new(),
            matcher: Matcher::new(Config::DEFAULT),
            last_click: None,
        };
        app.refilter();
        app.select(0);
        app
    }

    pub fn selected_host(&self) -> Option<&Host> {
        let entry = self.entries.get(self.table.selected()?)?;
        self.hosts.get(entry.index)
    }

    /// Session state of the selected connection, if it has one.
    pub fn selected_session(&self) -> Option<SessionState> {
        self.host_session(self.selected_host()?.id)
    }

    /// Session state of a connection: alive if any of its sessions is.
    pub fn host_session(&self, host: i64) -> Option<SessionState> {
        let mut states = self
            .sessions
            .iter()
            .filter(|(k, _)| k.host == host)
            .map(|(_, s)| *s);
        let first = states.next()?;
        Some(
            if first == SessionState::Alive || states.any(|s| s == SessionState::Alive) {
                SessionState::Alive
            } else {
                SessionState::Ended
            },
        )
    }

    pub fn host(&self, id: i64) -> Option<&Host> {
        self.hosts.iter().find(|h| h.id == id)
    }

    /// Session shown in the active pane.
    pub fn active_key(&self) -> Option<SessionKey> {
        self.columns
            .get(self.active_column)?
            .get(self.active_row)
            .copied()
    }

    fn alive_sessions(&self) -> usize {
        self.sessions
            .values()
            .filter(|s| **s == SessionState::Alive)
            .count()
    }

    /// Replaces the list (after save/delete/reload), trying to keep connection
    /// `select_id` selected or, failing that, the same position.
    pub fn set_hosts(&mut self, hosts: Vec<Host>, select_id: Option<i64>) {
        let previous = self.table.selected().unwrap_or(0);
        self.hosts = hosts;
        self.refilter();
        let by_id = select_id.and_then(|id| {
            self.entries
                .iter()
                .position(|e| self.hosts[e.index].id == id)
        });
        self.select(by_id.unwrap_or(previous));
        // Drop columns of connections that no longer exist.
        let gone: Vec<i64> = self
            .columns
            .iter()
            .flatten()
            .map(|k| k.host)
            .filter(|id| self.host(*id).is_none())
            .collect();
        for id in gone {
            self.remove_columns_of_host(id);
        }
    }

    /// Result of a `Save` request.
    pub fn on_saved(&mut self, result: Result<(i64, Vec<Host>), String>) {
        match result {
            Ok((id, hosts)) => {
                self.mode = Mode::Normal;
                self.set_hosts(hosts, Some(id));
                let alias = self
                    .selected_host()
                    .map(|h| h.data.alias.clone())
                    .unwrap_or_default();
                self.info(format!("Connection '{alias}' saved"));
            }
            Err(msg) => {
                if let Mode::Form(form) = &mut self.mode {
                    form.error = Some(msg);
                }
            }
        }
    }

    pub fn info(&mut self, text: impl Into<String>) {
        self.status = Some(Status {
            text: text.into(),
            error: false,
        });
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.status = Some(Status {
            text: text.into(),
            error: true,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;

    #[test]
    fn a_connection_is_alive_if_any_of_its_sessions_is() {
        let mut app = app();
        app.sessions.insert(SessionKey::ssh(1), SessionState::Ended);
        assert_eq!(app.host_session(1), Some(SessionState::Ended));
        app.sessions
            .insert(SessionKey::sftp(1), SessionState::Alive);
        assert_eq!(app.host_session(1), Some(SessionState::Alive));
        assert_eq!(app.host_session(2), None);
    }

    #[test]
    fn set_hosts_keeps_selection_by_id() {
        let mut app = app();
        app.on_key(ch('G'));
        let mut hosts = app.hosts.clone();
        hosts.rotate_left(1);
        app.set_hosts(hosts, Some(3));
        assert_eq!(app.selected_host().unwrap().id, 3);
    }
}
