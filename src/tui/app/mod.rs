//! TUI state and event handling (no dependency on a real terminal).
//!
//! Side-effecting operations (database, clipboard, $EDITOR, ssh sessions)
//! don't happen here: they are left in `request` and run by the main loop.

// TODO(refactor): this file mixes state, key/mouse handling, pane layout, the
// side tabs and ~1300 lines of tests. Split it into a `src/tui/app/` module
// (child modules can add `impl App` blocks and still see its private fields):
//
//   app/mod.rs      App struct, new(), accessors, Focus/Status/Mode/Entry/Outcome,
//                   set_hosts/on_saved/info/error/alive_sessions
//   app/types.rs    External, SessionKind, SessionKey, SessionState, Request, Pane
//   app/help.rs     HELP table, HelpState, on_help_key
//   app/sort.rs     SortOrder, frecency, set_sort
//   app/themes.rs   ThemePicker, open/close_themes, picker keys (from on_key)
//   app/list.rs     filtering and the connection list: select, refilter,
//                   query_changed, move_by, page, scroll_detail, on_search_key
//   app/tabs.rs     ListTab, select_side/move_side_by/set_tab/switch_tab, on_side_key
//   app/tags.rs     TagEntry, refresh_tags, select_tag, apply_tag, open_tag
//   app/layouts.rs  MAX_LAYOUT_NAME, layouts tab, place/restore layout,
//                   pane_layout, LayoutName prompt keys (from on_key)
//   app/panes.rs    column/pane geometry and management: MIN_* / MAX_COLUMNS,
//                   focus_*, remove_*, capacity checks, open_in_column, grid,
//                   stack/unstack, switch_session, input_targets
//   app/actions.rs  connection actions: connect/run/close/edit selected,
//                   close_all, open_form, quit, confirm dialogs (from on_key)
//   app/keys.rs     on_key dispatch, on_normal_key, on_alt_key, on_terminal_key,
//                   on_detail_key, on_paste, double_key, cycle_focus
//   app/mouse.rs    DOUBLE_CLICK, MouseSelection, on_mouse, on_selection_mouse, click_row
//   tests           one `mod tests` per new module, next to its code; shared
//                   helpers (host(), app(), key(), ch(), alt()...) in a
//                   #[cfg(test)] app/test_support.rs
//
// Every `TODO(refactor)` below marks where a block starts; `grep -rn
// 'TODO(refactor)' src/tui/app/` lists them. Move one module per commit,
// with `cargo test` and `cargo clippy --all-targets` green after each.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use nucleo_matcher::{Config, Matcher};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::widgets::TableState;

use super::form::{self, Form, FormEvent, FormKind};
use crate::db::{HistoryEntry, Layout};
use crate::model::{Host, HostData};
use crate::theme::Theme;

mod help;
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

use layouts::MAX_LAYOUT_NAME;

pub use help::{HELP, HelpState};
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

// TODO(refactor): Mode stays in app/mod.rs; its per-mode key handling moves out of on_key (see there).
pub enum Mode {
    Normal,
    Search,
    Help(HelpState),
    Form(Box<Form>),
    ConfirmDelete { alias: String },
    /// Typing the name to save the panes under, or the new name of the
    /// layout `rename`.
    LayoutName { name: String, rename: Option<String> },
    ConfirmDeleteLayout { name: String },
    ConfirmClose { id: i64, alias: String },
    ConfirmQuit { sessions: usize },
    /// Close every session (`sessions` of them are alive).
    ConfirmCloseAll { sessions: usize },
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

// TODO(refactor): App, new() and the accessors below stay in app/mod.rs.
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
        let mut states = self.sessions.iter().filter(|(k, _)| k.host == host).map(|(_, s)| *s);
        let first = states.next()?;
        Some(if first == SessionState::Alive || states.any(|s| s == SessionState::Alive) {
            SessionState::Alive
        } else {
            SessionState::Ended
        })
    }

    pub fn host(&self, id: i64) -> Option<&Host> {
        self.hosts.iter().find(|h| h.id == id)
    }

    /// Session shown in the active pane.
    pub fn active_key(&self) -> Option<SessionKey> {
        self.columns.get(self.active_column)?.get(self.active_row).copied()
    }

    // TODO(refactor): set_hosts, on_saved, info, error, alive_sessions stay in app/mod.rs.
    fn alive_sessions(&self) -> usize {
        self.sessions.values().filter(|s| **s == SessionState::Alive).count()
    }

    /// Replaces the list (after save/delete/reload), trying to keep connection
    /// `select_id` selected or, failing that, the same position.
    pub fn set_hosts(&mut self, hosts: Vec<Host>, select_id: Option<i64>) {
        let previous = self.table.selected().unwrap_or(0);
        self.hosts = hosts;
        self.refilter();
        let by_id = select_id.and_then(|id| {
            self.entries.iter().position(|e| self.hosts[e.index].id == id)
        });
        self.select(by_id.unwrap_or(previous));
        // Drop columns of connections that no longer exist.
        let gone: Vec<i64> =
            self.columns.iter().flatten().map(|k| k.host).filter(|id| self.host(*id).is_none()).collect();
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
                let alias = self.selected_host().map(|h| h.data.alias.clone()).unwrap_or_default();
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
        self.status = Some(Status { text: text.into(), error: false });
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.status = Some(Status { text: text.into(), error: true });
    }

    // TODO(refactor): move to app/actions.rs.
    /// Space: shows the selected connection in the active column.
    fn connect_selected(&mut self) {
        self.open_in_column(SessionKind::Ssh, false);
    }

    // TODO(refactor): move to app/actions.rs.
    fn quit(&mut self) {
        match self.alive_sessions() {
            0 => self.outcome = Some(Outcome::Quit),
            sessions => self.mode = Mode::ConfirmQuit { sessions },
        }
    }

    // TODO(refactor): move to app/keys.rs; the pane shortcuts could become App methods in app/panes.rs so this is only a key -> method table.
    /// Alt shortcuts: panes, focus and sessions, from anywhere.
    fn on_alt_key(&mut self, key: KeyEvent) -> bool {
        if !key.modifiers.contains(KeyModifiers::ALT) {
            return false;
        }
        let in_terminal = self.focus == Focus::Terminal;
        let (column, row) = (self.active_column, self.active_row);
        match key.code {
            // Panes one under the other: j/k (and l) go through all of them,
            // h back to the list.
            KeyCode::Char('j' | 'l') | KeyCode::Down | KeyCode::Right if in_terminal && self.stacked => {
                self.focus_stacked(true);
            }
            KeyCode::Char('k') | KeyCode::Up if in_terminal && self.stacked => self.focus_stacked(false),
            KeyCode::Char('h') | KeyCode::Left if in_terminal && self.stacked => {
                self.focus = Focus::List;
                self.zoomed = false;
            }
            // Focus, like vim; the list is the leftmost column.
            KeyCode::Char('h') | KeyCode::Left if in_terminal && column > 0 => {
                self.focus_pane(column - 1, row);
            }
            KeyCode::Char('h') | KeyCode::Left => {
                self.focus = Focus::List;
                self.zoomed = false;
            }
            KeyCode::Char('l') | KeyCode::Right if in_terminal => self.focus_pane(column + 1, row),
            KeyCode::Char('l') | KeyCode::Right => self.focus_pane(0, row),
            KeyCode::Char('j') | KeyCode::Down if in_terminal => self.focus_pane(column, row + 1),
            KeyCode::Char('k') | KeyCode::Up if in_terminal => {
                self.focus_pane(column, row.saturating_sub(1));
            }
            // In the list: the next / previous connection with a session.
            KeyCode::Char('j') | KeyCode::Down => self.switch_session(true),
            KeyCode::Char('k') | KeyCode::Up => self.switch_session(false),
            KeyCode::Char(c @ '1'..='9') => self.focus_column(usize::from(c as u8 - b'1')),
            // The session shown in the active pane.
            KeyCode::Char('n') => self.cycle_column_session(true),
            KeyCode::Char('p') => self.cycle_column_session(false),
            // In the Tags tab: every connection of the tag, in panes.
            KeyCode::Char('v') if !in_terminal && self.tab == ListTab::Tags => self.open_tag(),
            // Splits: a column on the right, or a pane below the last column.
            KeyCode::Char('v') => self.open_in_column(SessionKind::Ssh, true),
            KeyCode::Char('-') => self.open_below(),
            // History mode for the active pane's session.
            KeyCode::Char('s') => {
                if let Some(key) = self.active_key().filter(|k| self.sessions.contains_key(k)) {
                    self.focus_pane(column, row);
                    if !self.history_sessions.contains(&key) {
                        self.request = Some(Request::StartHistory(key));
                    }
                }
            }
            KeyCode::Char('w') => {
                let pane = if in_terminal {
                    Some((column, row))
                } else {
                    let host = self.selected_host().map(|h| h.id);
                    self.columns.iter().enumerate().find_map(|(c, panes)| {
                        panes.iter().position(|k| Some(k.host) == host).map(|r| (c, r))
                    })
                };
                if let Some(pane) = pane {
                    self.remove_pane(pane);
                    if in_terminal && !self.columns.is_empty() {
                        self.focus_pane(self.active_column, self.active_row);
                    }
                }
            }
            // Full screen for the active pane, inside sshh.
            KeyCode::Char('f' | 'z') if !self.columns.is_empty() => {
                self.zoomed = !self.zoomed;
                if self.zoomed {
                    self.focus_pane(column, row);
                }
            }
            KeyCode::Char('f' | 'z') => {}
            // Broadcast: what is typed in a pane goes to every visible one.
            KeyCode::Char('a') if self.broadcast => {
                self.broadcast = false;
                self.info("Broadcast off");
            }
            KeyCode::Char('a') if self.columns.is_empty() => self.error("Broadcast needs an open pane"),
            KeyCode::Char('a') => {
                self.broadcast = true;
                self.info("Broadcast on: keys go to every visible pane (Alt-a stops it)");
            }
            // With Shift, move: H/L the column, J stacks the pane, K unstacks it.
            KeyCode::Char('H') if in_terminal && column > 0 => {
                self.columns.swap(column, column - 1);
                self.focus_pane(column - 1, row);
            }
            KeyCode::Char('L') if in_terminal && column + 1 < self.columns.len() => {
                self.columns.swap(column, column + 1);
                self.focus_pane(column + 1, row);
            }
            KeyCode::Char('J') if in_terminal => self.stack_pane(),
            KeyCode::Char('K') if in_terminal => self.unstack_pane(),
            KeyCode::Char('H' | 'L' | 'J' | 'K') => {}
            _ => return false,
        }
        true
    }

    // TODO(refactor): move on_terminal_key and on_paste to app/keys.rs.
    /// Keys while a terminal column has focus: everything goes to ssh.
    fn on_terminal_key(&mut self, key: KeyEvent) {
        let Some(session) = self.active_key() else {
            self.focus = Focus::List;
            return;
        };
        if self.history_sessions.contains(&session) {
            self.request = Some(Request::HistoryKey(session, key));
            return;
        }
        match (self.sessions.get(&session), key.code) {
            (Some(SessionState::Alive), _) => self.request = Some(Request::Input(session, key)),
            (_, KeyCode::Enter | KeyCode::Char(' ')) => {
                if let Some(host) = self.host(session.host) {
                    self.request = Some(Request::OpenSession(Box::new(host.clone()), session.kind));
                }
            }
            (_, KeyCode::Esc) => self.focus = Focus::List,
            _ => {}
        }
    }

    pub fn on_paste(&mut self, text: &str) {
        match &mut self.mode {
            Mode::Normal if self.focus == Focus::Terminal => {
                if let Some(key) = self.active_key()
                    && self.sessions.get(&key) == Some(&SessionState::Alive)
                {
                    self.request = Some(Request::Paste(key, text.to_string()));
                }
            }
            Mode::Search => {
                self.query.extend(text.chars().filter(|c| !c.is_control()));
                self.query_changed();
            }
            Mode::Form(form) => form.paste(text),
            Mode::LayoutName { name, .. } => {
                let room = MAX_LAYOUT_NAME.saturating_sub(name.chars().count());
                name.extend(text.chars().filter(|c| !c.is_control()).take(room));
            }
            _ => {}
        }
    }

    // TODO(refactor): move to app/actions.rs.
    fn open_form(&mut self, kind: FormKind, focus: usize) {
        let data = match kind {
            FormKind::Edit(_) => match self.selected_host() {
                Some(host) => host.data.clone(),
                None => return,
            },
            _ => HostData::default(),
        };
        self.mode = Mode::Form(Box::new(Form::new(kind, &data).focus(focus)));
    }

    // TODO(refactor): move to app/keys.rs and keep it a thin dispatch: each Mode arm below becomes a method in its module.
    pub fn on_key(&mut self, key: KeyEvent) {
        self.status = None;
        self.selection = None;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if matches!(self.mode, Mode::Normal) {
            if self.on_alt_key(key) {
                return;
            }
            if self.focus == Focus::Terminal {
                self.on_terminal_key(key);
                return;
            }
        }
        match &mut self.mode {
            // TODO(refactor): -> on_form_key in app/actions.rs.
            Mode::Form(form) => match form.on_key(key) {
                // Only the wizard ignores destinations, and it isn't in the TUI.
                FormEvent::None | FormEvent::Ignore => {}
                FormEvent::Cancel => self.mode = Mode::Normal,
                FormEvent::Editor => self.request = Some(Request::Editor),
                FormEvent::Submit => {
                    let id = match form.kind {
                        FormKind::Edit(id) => Some(id),
                        _ => None,
                    };
                    if let Some(data) = form.submit() {
                        self.request = Some(Request::Save { id, data: Box::new(data) });
                    }
                }
            },
            // TODO(refactor): the Confirm* arms share the 'y/Y then back to Normal' shape: one on_confirm_key in app/actions.rs.
            Mode::ConfirmDelete { alias } => {
                if matches!(key.code, KeyCode::Char('y' | 'Y')) {
                    self.request = Some(Request::Delete { alias: alias.clone() });
                }
                self.mode = Mode::Normal;
            }
            Mode::LayoutName { .. } => self.on_layout_name_key(key, ctrl),
            Mode::ConfirmDeleteLayout { name } => {
                if matches!(key.code, KeyCode::Char('y' | 'Y')) {
                    self.request = Some(Request::DeleteLayout(name.clone()));
                }
                self.mode = Mode::Normal;
            }
            Mode::ConfirmClose { id, .. } => {
                let id = *id;
                self.mode = Mode::Normal;
                if matches!(key.code, KeyCode::Char('y' | 'Y')) {
                    self.request = Some(Request::CloseSessions(id));
                    self.remove_columns_of_host(id);
                    self.focus = Focus::List;
                }
            }
            Mode::Themes(_) => self.on_themes_key(key, ctrl),
            Mode::ConfirmQuit { .. } => {
                if matches!(key.code, KeyCode::Char('y' | 'Y')) {
                    self.outcome = Some(Outcome::Quit);
                }
                self.mode = Mode::Normal;
            }
            Mode::ConfirmCloseAll { .. } => {
                self.mode = Mode::Normal;
                if matches!(key.code, KeyCode::Char('y' | 'Y')) {
                    self.close_all();
                }
            }
            _ if ctrl && key.code == KeyCode::Char('c') => self.quit(),
            Mode::Help(_) => self.on_help_key(key, ctrl),
            Mode::Search => self.on_search_key(key, ctrl),
            Mode::Normal => self.on_normal_key(key, ctrl),
        }
    }

    // TODO(refactor): move on_normal_key, cycle_focus and on_detail_key to app/keys.rs.
    fn on_normal_key(&mut self, key: KeyEvent, ctrl: bool) {
        let pending = self.pending.take();
        if self.focus == Focus::Detail && self.on_detail_key(key, ctrl) {
            return;
        }
        if self.focus == Focus::List
            && self.tab != ListTab::Connections
            && self.on_side_key(key, ctrl, pending)
        {
            return;
        }
        match key.code {
            KeyCode::Char('[') => self.switch_tab(false),
            KeyCode::Char(']') => self.switch_tab(true),
            KeyCode::Char('q') => self.quit(),
            // Esc goes back one level; it never quits the app.
            KeyCode::Esc if pending.is_none() && !self.query.is_empty() => {
                self.query.clear();
                self.query_changed();
            }
            KeyCode::Char(' ') => self.connect_selected(),
            KeyCode::Enter => self.edit_selected(form::ALIAS),
            KeyCode::Char('/') => {
                self.tab = ListTab::Connections;
                self.mode = Mode::Search;
            }
            KeyCode::Char('?') => self.mode = Mode::Help(HelpState::default()),
            KeyCode::Tab => self.cycle_focus(true),
            KeyCode::BackTab => self.cycle_focus(false),
            KeyCode::Char('d') if ctrl => self.move_by(self.page() / 2),
            KeyCode::Char('u') if ctrl => self.move_by(-self.page() / 2),
            KeyCode::Char('f') if ctrl => self.move_by(self.page()),
            KeyCode::Char('b') if ctrl => self.move_by(-self.page()),
            KeyCode::Char('j') | KeyCode::Down => self.move_by(1),
            KeyCode::Char('k') | KeyCode::Up => self.move_by(-1),
            KeyCode::Char('G') | KeyCode::End => self.move_by(isize::MAX),
            KeyCode::Home => self.select(0),
            KeyCode::PageDown => self.move_by(self.page()),
            KeyCode::PageUp => self.move_by(-self.page()),
            KeyCode::Char('a') => self.open_form(FormKind::Add, form::ALIAS),
            KeyCode::Char('e') => self.edit_selected(form::ALIAS),
            KeyCode::Char('t') => self.edit_selected(form::TAGS),
            KeyCode::Char('R') => self.request = Some(Request::Reload),
            KeyCode::Char('T') => self.request = Some(Request::Themes),
            KeyCode::Char('f') if !ctrl => self.run_selected(External::Ssh),
            KeyCode::Char('s') => self.open_in_column(SessionKind::Sftp, true),
            KeyCode::Char('c') => self.run_selected(External::SshCopyId),
            KeyCode::Char('x') => self.close_selected(),
            KeyCode::Char('X') => match self.alive_sessions() {
                0 => self.close_all(),
                sessions => self.mode = Mode::ConfirmCloseAll { sessions },
            },
            KeyCode::Char('o') => {
                self.set_sort(self.sort.next());
                self.info(format!("Sort: {}", self.sort.label()));
                self.request = Some(Request::SaveSort(self.sort));
            }
            KeyCode::Char('*') => {
                if let Some(host) = self.selected_host() {
                    self.request = Some(Request::Pin { id: host.id, pinned: !host.data.pinned });
                }
            }
            KeyCode::Char(c @ ('g' | 'd' | 'y')) if !ctrl => {
                if pending == Some(c) {
                    self.double_key(c);
                } else {
                    self.pending = Some(c);
                }
            }
            _ => {}
        }
    }

    /// Tab / Shift-Tab: list → details → active terminal column (if there is
    /// one) and back. Inside the terminal Tab goes to ssh.
    fn cycle_focus(&mut self, forward: bool) {
        let mut panes = vec![Focus::List, Focus::Detail];
        if !self.columns.is_empty() {
            panes.push(Focus::Terminal);
        }
        let current = panes.iter().position(|f| *f == self.focus).unwrap_or(0);
        let next = if forward { current + 1 } else { current + panes.len() - 1 };
        match panes[next % panes.len()] {
            Focus::Terminal => self.focus_pane(self.active_column, self.active_row),
            pane => self.focus = pane,
        }
    }

    /// Keys while the detail pane has focus; returns false if not consumed.
    fn on_detail_key(&mut self, key: KeyEvent, ctrl: bool) -> bool {
        let half = (self.detail_area.height / 2).max(1) as isize;
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => self.scroll_detail(1),
            KeyCode::Char('k') | KeyCode::Up => self.scroll_detail(-1),
            KeyCode::Char('d') if ctrl => self.scroll_detail(half),
            KeyCode::Char('u') if ctrl => self.scroll_detail(-half),
            KeyCode::Esc => self.focus = Focus::List,
            _ => return false,
        }
        true
    }

    // TODO(refactor): move run_selected .. edit_selected to app/actions.rs.
    fn run_selected(&mut self, program: External) {
        if let Some(host) = self.selected_host() {
            self.request = Some(Request::External { program, host: Box::new(host.clone()) });
        }
    }

    /// Closes the selected connection's sessions (asking first if one is alive).
    fn close_selected(&mut self) {
        let Some(host) = self.selected_host() else { return };
        let (id, alias) = (host.id, host.data.alias.clone());
        match self.selected_session() {
            Some(SessionState::Alive) => self.mode = Mode::ConfirmClose { id, alias },
            Some(SessionState::Ended) => {
                self.request = Some(Request::CloseSessions(id));
                self.remove_columns_of_host(id);
            }
            None => {}
        }
    }

    /// Closes every session and pane.
    fn close_all(&mut self) {
        if self.sessions.is_empty() && self.columns.is_empty() {
            self.info("No sessions open");
            return;
        }
        self.request = Some(Request::CloseAllSessions);
        let hosts: Vec<i64> = self.columns.iter().flatten().map(|k| k.host).collect();
        for host in hosts {
            self.remove_columns_of_host(host);
        }
        self.focus = Focus::List;
    }

    fn edit_selected(&mut self, focus: usize) {
        if let Some(id) = self.selected_host().map(|h| h.id) {
            self.open_form(FormKind::Edit(id), focus);
        }
    }

    // TODO(refactor): move to app/keys.rs.
    fn double_key(&mut self, c: char) {
        match c {
            'g' => self.select(0),
            'd' => {
                if let Some(host) = self.selected_host() {
                    self.mode = Mode::ConfirmDelete { alias: host.data.alias.clone() };
                }
            }
            'y' => {
                if let Some(host) = self.selected_host() {
                    self.request = Some(Request::Copy(Box::new(host.data.clone())));
                }
            }
            _ => {}
        }
    }
}

// TODO(refactor): split these tests next to the code they test (one `mod tests` per new module); helpers used by more than one module go to app/test_support.rs (host, app, key, ch, ctrl, alt, type_query, aliases, app_with_sessions, app_with_two_columns, names and columns are already there).
#[cfg(test)]
mod tests {
    use super::*;
    use super::test_support::*;

    #[test]
    fn vim_navigation() {
        let mut app = app();
        app.rows_area = Rect::new(0, 0, 40, 10);
        app.on_key(ch('k'));
        assert_eq!(app.table.selected(), Some(0));
        app.on_key(ch('G'));
        assert_eq!(app.table.selected(), Some(2));
        app.on_key(ch('j'));
        assert_eq!(app.table.selected(), Some(2));
        // A single `g` doesn't move; `gg` goes to the top.
        app.on_key(ch('g'));
        assert_eq!(app.table.selected(), Some(2));
        app.on_key(ch('g'));
        assert_eq!(app.table.selected(), Some(0));
        // `g` followed by another key cancels the prefix.
        app.on_key(ch('g'));
        app.on_key(ch('j'));
        app.on_key(ch('g'));
        assert_eq!(app.table.selected(), Some(1));
        app.on_key(ctrl('f'));
        assert_eq!(app.table.selected(), Some(2));
        app.on_key(ctrl('b'));
        assert_eq!(app.table.selected(), Some(0));
    }

    #[test]
    fn esc_never_quits() {
        let mut app = app();
        type_query(&mut app, "dev");
        app.on_key(key(KeyCode::Esc));
        assert!(matches!(app.mode, Mode::Normal));
        app.on_key(key(KeyCode::Esc));
        assert_eq!(app.query, "");
        app.on_key(key(KeyCode::Esc));
        assert_eq!(app.outcome, None);
        app.on_key(ch('q'));
        assert_eq!(app.outcome, Some(Outcome::Quit));
    }

    #[test]
    fn a_connection_is_alive_if_any_of_its_sessions_is() {
        let mut app = app();
        app.sessions.insert(SessionKey::ssh(1), SessionState::Ended);
        assert_eq!(app.host_session(1), Some(SessionState::Ended));
        app.sessions.insert(SessionKey::sftp(1), SessionState::Alive);
        assert_eq!(app.host_session(1), Some(SessionState::Alive));
        assert_eq!(app.host_session(2), None);
    }

    #[test]
    fn x_closes_every_session_of_the_connection() {
        let mut app = app_with_sessions();
        app.on_key(ch(' '));
        app.on_key(alt('h'));
        app.on_key(ch('s'));
        app.sessions.insert(SessionKey::sftp(2), SessionState::Alive);
        app.on_key(alt('h'));
        app.on_key(alt('h'));
        app.on_key(ch('x'));
        app.on_key(ch('y'));
        assert_eq!(app.request, Some(Request::CloseSessions(2)));
        assert!(app.columns.is_empty());
    }

    #[test]
    fn alt_s_enters_history_mode_and_routes_keys_to_it() {
        let mut app = app_with_sessions();
        app.on_key(alt('s'));
        assert_eq!(app.request, None, "no column open");
        app.on_key(ch(' '));
        app.on_key(alt('h'));
        app.on_key(alt('s'));
        assert_eq!((app.focus, app.request.take()), (Focus::Terminal, Some(Request::StartHistory(SessionKey::ssh(2)))));
        // The loop reports the session is in history mode: keys go there.
        app.history_sessions.insert(SessionKey::ssh(2));
        app.on_key(ch('k'));
        assert_eq!(app.request.take(), Some(Request::HistoryKey(SessionKey::ssh(2), ch('k'))));
        app.on_key(alt('s'));
        assert_eq!(app.request, None);
        app.history_sessions.clear();
        app.on_key(ch('k'));
        assert_eq!(app.request.take(), Some(Request::Input(SessionKey::ssh(2), ch('k'))));
    }

    #[test]
    fn dd_asks_before_deleting() {
        let mut app = app();
        app.on_key(ch('j'));
        app.on_key(ch('d'));
        assert!(matches!(app.mode, Mode::Normal));
        app.on_key(ch('d'));
        assert!(matches!(&app.mode, Mode::ConfirmDelete { alias } if alias == "db1"));
        app.on_key(ch('n'));
        assert_eq!(app.request, None);

        app.on_key(ch('d'));
        app.on_key(ch('d'));
        app.on_key(ch('y'));
        assert_eq!(app.request, Some(Request::Delete { alias: "db1".into() }));
    }

    #[test]
    fn quick_actions() {
        for (c, program) in [('c', External::SshCopyId), ('f', External::Ssh)] {
            let mut app = app();
            app.on_key(ch(c));
            assert!(
                matches!(&app.request, Some(Request::External { program: p, host }) if *p == program && host.id == 1),
                "{c}"
            );
        }
    }

    #[test]
    fn terminal_focus_sends_keys_to_the_active_column() {
        let mut app = app_with_sessions();
        app.on_key(ch(' '));
        for k in [ch('q'), ctrl('c'), key(KeyCode::Esc), ch('/'), key(KeyCode::Tab)] {
            app.on_key(k);
            assert_eq!(app.request.take(), Some(Request::Input(SessionKey::ssh(2), k)));
        }
        assert_eq!(app.outcome, None);
        app.on_paste("ls\n");
        assert_eq!(app.request.take(), Some(Request::Paste(SessionKey::ssh(2), "ls\n".into())));
    }

    #[test]
    fn ended_session_reconnects_on_enter() {
        let mut app = app_with_sessions();
        app.on_key(ch('j'));
        app.on_key(ch(' '));
        app.request = None;
        app.on_key(ch('a'));
        assert_eq!(app.request, None);
        app.on_key(key(KeyCode::Enter));
        assert!(matches!(&app.request, Some(Request::OpenSession(h, SessionKind::Ssh)) if h.id == 3));
        app.request = None;
        app.on_key(ch(' '));
        assert!(matches!(&app.request, Some(Request::OpenSession(h, SessionKind::Ssh)) if h.id == 3));
    }

    #[test]
    fn shift_x_closes_every_session_and_pane() {
        let mut app = app_with_sessions();
        app.on_key(ch(' '));
        app.on_key(alt('h'));
        app.on_key(ch('j'));
        app.on_key(alt('v'));
        app.on_key(alt('h'));
        app.on_key(alt('h'));
        assert_eq!(app.focus, Focus::List);
        assert_eq!(app.columns.len(), 2);
        app.request = None;
        // One session is alive: it asks first; anything but `y` cancels.
        app.on_key(ch('X'));
        assert!(matches!(app.mode, Mode::ConfirmCloseAll { sessions: 1 }));
        app.on_key(ch('n'));
        assert_eq!(app.request, None);
        assert_eq!(app.columns.len(), 2);
        app.on_key(ch('X'));
        app.on_key(ch('y'));
        assert_eq!(app.request.take(), Some(Request::CloseAllSessions));
        assert!(app.columns.is_empty());
        assert_eq!(app.focus, Focus::List);

        // Only ended sessions: no question.
        app.sessions.remove(&SessionKey::ssh(2));
        app.on_key(ch('X'));
        assert_eq!(app.request.take(), Some(Request::CloseAllSessions));
        // Nothing open: just a message.
        app.sessions.clear();
        app.on_key(ch('X'));
        assert_eq!(app.request, None);
        assert_eq!(app.status.as_ref().unwrap().text, "No sessions open");
    }

    #[test]
    fn closing_and_quitting_ask_when_sessions_are_alive() {
        let mut app = app_with_sessions();
        app.on_key(ch(' '));
        app.on_key(alt('h'));
        app.on_key(ch('x'));
        assert!(matches!(&app.mode, Mode::ConfirmClose { id: 2, .. }));
        app.on_key(ch('y'));
        assert_eq!(app.request.take(), Some(Request::CloseSessions(2)));
        assert!(app.columns.is_empty());

        app.on_key(ch('q'));
        assert!(matches!(app.mode, Mode::ConfirmQuit { sessions: 1 }));
        app.on_key(ch('n'));
        assert_eq!(app.outcome, None);
        app.on_key(ctrl('c'));
        app.on_key(ch('y'));
        assert_eq!(app.outcome, Some(Outcome::Quit));
    }

    #[test]
    fn yy_copies() {
        let mut app = app();
        app.on_key(ch('y'));
        app.on_key(ch('y'));
        assert!(matches!(app.request, Some(Request::Copy(ref d)) if d.alias == "web1"));
    }

    #[test]
    fn enter_and_e_edit_the_selection() {
        for k in [key(KeyCode::Enter), ch('e')] {
            let mut app = app();
            app.on_key(k);
            assert!(matches!(&app.mode, Mode::Form(f) if f.kind == FormKind::Edit(1)));
        }
    }

    #[test]
    fn edit_form_submits_save_request() {
        let mut app = app();
        app.on_key(ch('t'));
        let Mode::Form(form) = &app.mode else { panic!("no form") };
        assert_eq!((form.kind, form.focus), (FormKind::Edit(1), form::TAGS));
        for c in ", nuevo".chars() {
            app.on_key(ch(c));
        }
        app.on_key(key(KeyCode::Enter));
        let Some(Request::Save { id: Some(1), data }) = &app.request else {
            panic!("expected Save: {:?}", app.request)
        };
        assert_eq!(data.tags, ["prod", "web", "nuevo"]);

        let mut hosts = app.hosts.clone();
        hosts[0].data = (**data).clone();
        app.on_saved(Ok((1, hosts)));
        assert!(matches!(app.mode, Mode::Normal));
        assert_eq!(app.selected_host().unwrap().data.tags.len(), 3);
    }

    #[test]
    fn save_error_stays_in_form() {
        let mut app = app();
        app.on_key(ch('a'));
        app.on_saved(Err("already exists".into()));
        let Mode::Form(form) = &app.mode else { panic!("no form") };
        assert_eq!(form.error.as_deref(), Some("already exists"));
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

    #[test]
    fn tab_cycles_panes() {
        let mut app = app();
        app.on_key(key(KeyCode::Tab));
        assert_eq!(app.focus, Focus::Detail);
        app.on_key(key(KeyCode::Tab));
        assert_eq!(app.focus, Focus::List);
        app.on_key(key(KeyCode::BackTab));
        assert_eq!(app.focus, Focus::Detail);

        // With a column the terminal joins the cycle; inside it Tab goes to ssh.
        let mut app = app_with_sessions();
        app.on_key(ch(' '));
        app.on_key(alt('h'));
        app.on_key(key(KeyCode::BackTab));
        assert_eq!(app.focus, Focus::Terminal);
        app.on_key(key(KeyCode::Tab));
        assert_eq!(app.request.take(), Some(Request::Input(SessionKey::ssh(2), key(KeyCode::Tab))));
        app.on_key(alt('h'));
        app.on_key(key(KeyCode::Tab));
        app.on_key(key(KeyCode::Tab));
        assert_eq!(app.focus, Focus::Terminal);
    }

    #[test]
    fn detail_focus_scrolls() {
        let mut app = app();
        app.on_key(key(KeyCode::Tab));
        app.on_key(ch('j'));
        app.on_key(ch('j'));
        assert_eq!((app.detail_scroll, app.table.selected()), (2, Some(0)));
        app.on_key(key(KeyCode::Esc));
        assert_eq!(app.focus, Focus::List);
        app.on_key(ch('j'));
        assert_eq!((app.detail_scroll, app.table.selected()), (0, Some(1)));
    }
}
