//! Terminal panes: columns of stacked panes, their focus and size limits,
//! opening sessions in them, stacking, zoom and broadcast.

use super::{App, Focus, Mode, Pane, Request, SessionKey, SessionKind, SessionState};
use crate::keys::Action;
use crate::model::Host;

/// Narrowest terminal column allowed when splitting.
pub const MIN_COLUMN_WIDTH: u16 = 40;
/// Shortest pane allowed when stacking panes in a column.
const MIN_PANE_HEIGHT: u16 = 6;
/// Columns reachable with Alt-1..Alt-9.
const MAX_COLUMNS: usize = 9;

impl App {
    /// Sessions that get what is typed in the pane of `key`: only that one,
    /// or with broadcast on, also every other visible pane with a live session
    /// of the same kind (not in history mode).
    pub fn input_targets(&self, key: SessionKey) -> Vec<SessionKey> {
        let mut targets = vec![key];
        if self.broadcast && !self.zoomed {
            targets.extend(self.columns.iter().flatten().copied().filter(|k| {
                *k != key
                    && k.kind == key.kind
                    && self.sessions.get(k) == Some(&SessionState::Alive)
                    && !self.history_sessions.contains(k)
            }));
        }
        targets
    }

    /// Pane showing session `key`, if any.
    pub(super) fn pane_of(&self, key: SessionKey) -> Option<Pane> {
        self.columns
            .iter()
            .enumerate()
            .find_map(|(c, column)| column.iter().position(|k| *k == key).map(|r| (c, r)))
    }

    /// Focuses pane (`column`, `row`), clamping the row to the column, and
    /// selects its connection in the list.
    pub(super) fn focus_pane(&mut self, column: usize, row: usize) {
        let Some(panes) = self.columns.get(column) else {
            return;
        };
        let row = row.min(panes.len() - 1);
        let key = panes[row];
        self.active_column = column;
        self.active_row = row;
        self.mode = Mode::Normal;
        self.focus = Focus::Terminal;
        if let Some(entry) = self
            .entries
            .iter()
            .position(|e| self.hosts[e.index].id == key.host)
        {
            self.select(entry);
        }
    }

    /// With the panes one under the other: focuses the next (or previous) one,
    /// in order, column by column.
    pub(super) fn focus_stacked(&mut self, forward: bool) {
        let panes: Vec<Pane> = self
            .columns
            .iter()
            .enumerate()
            .flat_map(|(c, panes)| (0..panes.len()).map(move |r| (c, r)))
            .collect();
        let Some(index) = panes
            .iter()
            .position(|&p| p == (self.active_column, self.active_row))
        else {
            return;
        };
        let next = if forward {
            (index + 1).min(panes.len() - 1)
        } else {
            index.saturating_sub(1)
        };
        let (column, row) = panes[next];
        self.focus_pane(column, row);
    }

    /// Focuses column `index`, keeping the active row if it has it.
    pub(super) fn focus_column(&mut self, index: usize) {
        self.focus_pane(index, self.active_row);
    }

    /// Removes the pane showing session `key`, if any.
    pub fn remove_column_of(&mut self, key: SessionKey) {
        if let Some(pane) = self.pane_of(key) {
            self.remove_pane(pane);
        }
    }

    /// Removes every pane of connection `host`.
    pub fn remove_columns_of_host(&mut self, host: i64) {
        while let Some(pane) = self
            .columns
            .iter()
            .enumerate()
            .find_map(|(c, column)| column.iter().position(|k| k.host == host).map(|r| (c, r)))
        {
            self.remove_pane(pane);
        }
    }

    /// Removes a pane; the rest of its column (or the other columns) take the
    /// space.
    pub(super) fn remove_pane(&mut self, (column, row): Pane) {
        let Some(panes) = self.columns.get_mut(column) else {
            return;
        };
        if row >= panes.len() {
            return;
        }
        panes.remove(row);
        if panes.is_empty() {
            self.columns.remove(column);
            if column < self.active_column {
                self.active_column -= 1;
            }
        } else if column == self.active_column && row < self.active_row {
            self.active_row -= 1;
        }
        if self.columns.is_empty() {
            self.active_column = 0;
            self.active_row = 0;
            self.zoomed = false;
            self.broadcast = false;
            if self.focus == Focus::Terminal {
                self.focus = Focus::List;
            }
        } else {
            self.active_column = self.active_column.min(self.columns.len() - 1);
            self.active_row = self
                .active_row
                .min(self.columns[self.active_column].len() - 1);
        }
    }

    pub(super) fn max_columns(&self) -> usize {
        // The list gets narrower as columns are added.
        match self.columns_room.max(self.columns_area.width) {
            0 => MAX_COLUMNS,
            width => usize::from(width / MIN_COLUMN_WIDTH).clamp(1, MAX_COLUMNS),
        }
    }

    pub(super) fn max_panes_per_column(&self) -> usize {
        match self.columns_area.height {
            0 => MAX_COLUMNS,
            height => usize::from(height / MIN_PANE_HEIGHT).max(1),
        }
    }

    /// In portrait mode every pane goes under the previous one: how many fit.
    pub(super) fn stacked_capacity(&self) -> Option<usize> {
        self.portrait.then(|| match self.columns_area.height {
            0 => MAX_COLUMNS,
            height => usize::from(height / MIN_PANE_HEIGHT).clamp(1, MAX_COLUMNS),
        })
    }

    pub(super) fn total_panes(&self) -> usize {
        self.columns.iter().map(Vec::len).sum()
    }

    pub(super) fn room_for_column(&self) -> bool {
        match self.stacked_capacity() {
            Some(capacity) => self.total_panes() < capacity,
            None => self.columns.len() < self.max_columns(),
        }
    }

    pub(super) fn room_for_pane(&self, column: usize) -> bool {
        match self.stacked_capacity() {
            Some(capacity) => self.total_panes() < capacity,
            None => self.columns[column].len() < self.max_panes_per_column(),
        }
    }

    pub(super) fn no_room_for_columns(&mut self) {
        if self.portrait {
            self.no_room_for_panes();
        } else {
            self.error(format!(
                "No room for another column (at least {MIN_COLUMN_WIDTH} characters each)"
            ));
        }
    }

    pub(super) fn no_room_for_panes(&mut self) {
        self.error(format!(
            "No room for another pane (at least {MIN_PANE_HEIGHT} lines each)"
        ));
    }

    /// Shows a session of the selected connection in the active pane or, with
    /// `new_column`, in a new column right of the active one. Opens the session
    /// if needed. A session already shown in a pane just gets focused.
    pub(super) fn open_in_column(&mut self, kind: SessionKind, new_column: bool) {
        let Some(host) = self.selected_host().cloned() else {
            return;
        };
        let key = SessionKey {
            host: host.id,
            kind,
        };
        let (column, row) = match self.pane_of(key) {
            Some(pane) => {
                if new_column {
                    self.already_open(&host, kind, pane);
                }
                pane
            }
            None if new_column || self.columns.is_empty() => {
                if !self.room_for_column() {
                    self.no_room_for_columns();
                    return;
                }
                let index = if self.columns.is_empty() {
                    0
                } else {
                    self.active_column + 1
                };
                self.columns.insert(index, vec![key]);
                self.zoomed = false;
                (index, 0)
            }
            None => {
                self.columns[self.active_column][self.active_row] = key;
                (self.active_column, self.active_row)
            }
        };
        if self.sessions.get(&key) != Some(&SessionState::Alive) {
            self.request = Some(Request::OpenSession(Box::new(host), kind));
        }
        self.focus_pane(column, row);
    }

    /// Alt--: shows the selected connection in a new pane below the last column.
    pub(super) fn open_below(&mut self) {
        if self.columns.is_empty() {
            self.open_in_column(SessionKind::Ssh, true);
            return;
        }
        let Some(host) = self.selected_host().cloned() else {
            return;
        };
        let key = SessionKey::ssh(host.id);
        if let Some(pane) = self.pane_of(key) {
            self.already_open(&host, SessionKind::Ssh, pane);
            self.focus_pane(pane.0, pane.1);
            return;
        }
        let last = self.columns.len() - 1;
        if !self.room_for_pane(last) {
            self.no_room_for_panes();
            return;
        }
        self.columns[last].push(key);
        self.zoomed = false;
        if self.sessions.get(&key) != Some(&SessionState::Alive) {
            self.request = Some(Request::OpenSession(Box::new(host), SessionKind::Ssh));
        }
        self.focus_pane(last, self.columns[last].len() - 1);
    }

    /// Arranges sessions in as many columns as fit, stacking the rest evenly.
    /// The ones that don't fit are left out.
    /// In portrait mode, as many as fit, one per column (they are drawn one
    /// under the other anyway).
    pub(super) fn grid(&self, mut keys: Vec<SessionKey>) -> Vec<Vec<SessionKey>> {
        if let Some(capacity) = self.stacked_capacity() {
            keys.truncate(capacity);
            return keys.into_iter().map(|key| vec![key]).collect();
        }
        let max_columns = self.max_columns();
        keys.truncate(max_columns * self.max_panes_per_column());
        let (total, count) = (keys.len(), keys.len().min(max_columns));
        let mut keys = keys.into_iter();
        (0..count)
            .map(|c| {
                keys.by_ref()
                    .take(total / count + usize::from(c < total % count))
                    .collect()
            })
            .collect()
    }

    /// Replaces the panes with `columns` (not empty), focusing the first one
    /// and asking for the sessions that aren't alive.
    pub(super) fn show_panes(&mut self, columns: Vec<Vec<SessionKey>>) {
        self.columns = columns;
        self.zoomed = false;
        self.focus_pane(0, 0);
        let missing: Vec<(Host, SessionKind)> = self
            .columns
            .iter()
            .flatten()
            .filter(|key| self.sessions.get(key) != Some(&SessionState::Alive))
            .filter_map(|key| Some((self.host(key.host)?.clone(), key.kind)))
            .collect();
        if !missing.is_empty() {
            self.request = Some(Request::OpenSessions(missing));
        }
    }

    pub(super) fn already_open(&mut self, host: &Host, kind: SessionKind, (column, row): Pane) {
        let (alias, kind) = (&host.data.alias, kind.label());
        let place = match self.columns[column].len() {
            1 => format!("column {}", column + 1),
            _ => format!("column {}, pane {}", column + 1, row + 1),
        };
        self.info(format!("'{alias}' ({kind}) is already open in {place}"));
    }

    /// Alt-Shift-j: moves the active pane below the column on its right (or on
    /// its left, if it's the last one).
    pub(super) fn stack_pane(&mut self) {
        let Some(key) = self.active_key() else { return };
        let (column, row) = (self.active_column, self.active_row);
        let mut target = if column + 1 < self.columns.len() {
            column + 1
        } else if column > 0 {
            column - 1
        } else {
            return;
        };
        // Moving a pane doesn't change how many there are, which is what
        // limits them in portrait mode.
        if !self.portrait && self.columns[target].len() >= self.max_panes_per_column() {
            self.no_room_for_panes();
            return;
        }
        self.columns[column].remove(row);
        if self.columns[column].is_empty() {
            self.columns.remove(column);
            if target > column {
                target -= 1;
            }
        }
        self.columns[target].push(key);
        self.focus_pane(target, self.columns[target].len() - 1);
    }

    /// Alt-Shift-k: takes the active pane out of its stack into its own column,
    /// right of it.
    pub(super) fn unstack_pane(&mut self) {
        let (column, row) = (self.active_column, self.active_row);
        if self.columns.get(column).is_none_or(|panes| panes.len() < 2) {
            return;
        }
        let room = if self.portrait {
            self.columns.len() < MAX_COLUMNS
        } else {
            self.columns.len() < self.max_columns()
        };
        if !room {
            self.no_room_for_columns();
            return;
        }
        let key = self.columns[column].remove(row);
        self.columns.insert(column + 1, vec![key]);
        self.focus_pane(column + 1, 0);
    }

    /// Moves the selection to the next (or previous) connection with a session.
    pub(super) fn switch_session(&mut self, forward: bool) {
        let with_session: Vec<usize> = (0..self.entries.len())
            .filter(|&i| {
                self.host_session(self.hosts[self.entries[i].index].id)
                    .is_some()
            })
            .collect();
        let current = self.table.selected().unwrap_or(0);
        let next = if forward {
            with_session
                .iter()
                .find(|&&i| i > current)
                .or(with_session.first())
        } else {
            with_session
                .iter()
                .rev()
                .find(|&&i| i < current)
                .or(with_session.last())
        };
        if let Some(&next) = next {
            self.select(next);
        }
    }

    /// Shows the next (or previous) session in the active pane, skipping
    /// sessions already visible in other panes.
    pub(super) fn cycle_column_session(&mut self, forward: bool) {
        let Some(current) = self.active_key() else {
            return;
        };
        let candidates: Vec<SessionKey> = self
            .entries
            .iter()
            .flat_map(|e| {
                let id = self.hosts[e.index].id;
                [SessionKey::ssh(id), SessionKey::sftp(id)]
            })
            .filter(|k| {
                self.sessions.contains_key(k) && (*k == current || self.pane_of(*k).is_none())
            })
            .collect();
        let Some(pos) = candidates.iter().position(|k| *k == current) else {
            return;
        };
        let next = if forward {
            pos + 1
        } else {
            pos + candidates.len() - 1
        };
        self.columns[self.active_column][self.active_row] = candidates[next % candidates.len()];
        self.focus_pane(self.active_column, self.active_row);
    }

    /// Alt-h from the leftmost column: back to the list.
    pub(super) fn focus_list(&mut self) {
        self.focus = Focus::List;
        self.zoomed = false;
    }

    /// Alt-s: history mode for the active pane's session.
    pub(super) fn start_history(&mut self) {
        if let Some(key) = self.active_key().filter(|k| self.sessions.contains_key(k)) {
            self.focus_pane(self.active_column, self.active_row);
            if !self.history_sessions.contains(&key) {
                self.request = Some(Request::StartHistory(key));
            }
        }
    }

    /// Alt-w: closes the active pane or, from the list, the first pane of the
    /// selected connection. Its session keeps running.
    pub(super) fn close_pane(&mut self) {
        let in_terminal = self.focus == Focus::Terminal;
        let pane = if in_terminal {
            Some((self.active_column, self.active_row))
        } else {
            let host = self.selected_host().map(|h| h.id);
            self.columns.iter().enumerate().find_map(|(c, panes)| {
                panes
                    .iter()
                    .position(|k| Some(k.host) == host)
                    .map(|r| (c, r))
            })
        };
        if let Some(pane) = pane {
            self.remove_pane(pane);
            if in_terminal && !self.columns.is_empty() {
                self.focus_pane(self.active_column, self.active_row);
            }
        }
    }

    /// Alt-f / Alt-z: full screen for the active pane, inside sshh.
    pub(super) fn toggle_zoom(&mut self) {
        if self.columns.is_empty() {
            return;
        }
        self.zoomed = !self.zoomed;
        if self.zoomed {
            self.focus_pane(self.active_column, self.active_row);
        }
    }

    /// Alt-a: broadcast on/off.
    pub(super) fn toggle_broadcast(&mut self) {
        if self.broadcast {
            self.broadcast = false;
            self.info("Broadcast off");
        } else if self.columns.is_empty() {
            self.error("Broadcast needs an open pane");
        } else {
            self.broadcast = true;
            let stop = self.keymap.first(Action::Broadcast);
            self.info(format!(
                "Broadcast on: keys go to every visible pane ({stop} stops it)"
            ));
        }
    }

    /// Alt-H / Alt-L: swaps the active column with its left / right neighbour.
    pub(super) fn move_column(&mut self, right: bool) {
        let (column, row) = (self.active_column, self.active_row);
        let to = if right {
            column.checked_add(1)
        } else {
            column.checked_sub(1)
        };
        if let Some(to) = to.filter(|&to| to < self.columns.len()) {
            self.columns.swap(column, to);
            self.focus_pane(to, row);
        }
    }
}

#[cfg(test)]
mod tests {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::layout::Rect;

    use super::*;
    use crate::tui::app::test_support::*;

    #[test]
    fn s_opens_sftp_in_a_new_column_next_to_ssh() {
        let mut app = app_with_sessions();
        app.on_key(ch(' '));
        app.on_key(alt('h'));
        app.on_key(ch('s'));
        assert_eq!(app.columns, [[SessionKey::ssh(2)], [SessionKey::sftp(2)]]);
        assert_eq!((app.focus, app.active_column), (Focus::Terminal, 1));
        assert!(
            matches!(&app.request, Some(Request::OpenSession(h, SessionKind::Sftp)) if h.id == 2)
        );

        // Again: it's already open, so it's just focused.
        app.sessions
            .insert(SessionKey::sftp(2), SessionState::Alive);
        app.request = None;
        app.on_key(alt('h'));
        app.on_key(alt('h'));
        app.on_key(ch('s'));
        assert_eq!(
            (app.columns.len(), app.active_column, &app.request),
            (2, 1, &None)
        );
        // Keys go to the sftp session of the active column.
        app.on_key(ch('l'));
        assert_eq!(
            app.request.take(),
            Some(Request::Input(SessionKey::sftp(2), ch('l')))
        );
    }

    #[test]
    fn alt_n_also_cycles_through_sftp_sessions() {
        let mut app = app_with_sessions();
        app.sessions
            .insert(SessionKey::sftp(2), SessionState::Alive);
        app.on_key(ch(' '));
        app.on_key(alt('n'));
        assert_eq!(app.columns, [[SessionKey::sftp(2)]]);
        app.on_key(alt('n'));
        assert_eq!(app.columns, [[SessionKey::ssh(3)]]);
    }

    #[test]
    fn the_list_shrinks_to_make_room_for_columns() {
        let mut app = app_with_two_columns();
        // Two columns of 60 now, but the list can shrink to leave 160.
        app.columns_area = Rect::new(80, 0, 120, 30);
        assert_eq!(app.max_columns(), 3);
        app.columns_room = 160;
        assert_eq!(app.max_columns(), 4);
    }

    #[test]
    fn portrait_stacks_the_panes_and_limits_them_by_height() {
        let mut app = app_with_two_columns();
        // Narrow and 12 lines high: room for two panes of 6 lines.
        (app.portrait, app.stacked) = (true, true);
        app.columns_area = Rect::new(0, 0, 80, 12);
        // Alt-j/k go through every pane in order; Alt-h goes back to the list.
        app.on_key(alt('k'));
        assert_eq!((app.active_column, app.active_row), (0, 0));
        app.on_key(alt('j'));
        app.on_key(alt('j'));
        assert_eq!((app.active_column, app.active_row), (1, 0));
        app.on_key(alt('h'));
        assert_eq!(app.focus, Focus::List);
        // A third pane doesn't fit, whatever its width.
        let web1 = app
            .entries
            .iter()
            .position(|e| app.hosts[e.index].id == 1)
            .unwrap();
        app.select(web1);
        app.on_key(alt('v'));
        assert_eq!(columns(&app), ["db1", "dev"]);
        assert!(
            app.status
                .as_ref()
                .is_some_and(|s| s.error && s.text.contains("lines"))
        );
        // Moving panes around is fine: there are as many.
        app.on_key(alt('l'));
        app.on_key(alt('J'));
        assert_eq!(columns(&app), ["dev/db1"]);
        // A layout that doesn't fit is cut, one pane per column.
        app.set_layouts(vec![layout()], None);
        app.on_key(alt('h'));
        app.on_key(ch('['));
        app.on_key(ch(' '));
        assert_eq!(columns(&app), ["web1", "db1"]);
    }

    #[test]
    fn space_shows_the_selection_in_the_active_column() {
        let mut app = app_with_sessions();
        app.on_key(ch(' '));
        // db1's session is alive: shown without reopening it.
        assert_eq!(
            (columns(&app), app.focus, &app.request),
            (names(&["db1"]), Focus::Terminal, &None)
        );
        app.on_key(alt('h'));
        app.on_key(ch('k'));
        app.on_key(ch(' '));
        assert_eq!(columns(&app), ["web1"]);
        assert!(
            matches!(&app.request, Some(Request::OpenSession(h, SessionKind::Ssh)) if h.id == 1)
        );
    }

    #[test]
    fn alt_v_splits_and_alt_h_l_navigate_columns() {
        let mut app = app_with_two_columns();
        assert_eq!(columns(&app), ["db1", "dev"]);
        assert_eq!((app.focus, app.active_column), (Focus::Terminal, 1));
        app.on_key(alt('h'));
        assert_eq!(app.active_column, 0);
        // The list selection follows the focused column.
        assert_eq!(app.selected_host().unwrap().data.alias, "db1");
        app.on_key(alt('h'));
        assert_eq!(app.focus, Focus::List);
        app.on_key(alt('l'));
        assert_eq!((app.focus, app.active_column), (Focus::Terminal, 0));
        app.on_key(alt('2'));
        assert_eq!(app.active_column, 1);
        app.on_key(alt('9'));
        assert_eq!(app.active_column, 1);
        app.on_key(alt('l'));
        assert_eq!(app.active_column, 1);
        // A connection already in a column is focused, not opened twice.
        app.on_key(alt('h'));
        app.on_key(alt('h'));
        app.on_key(alt('v'));
        assert_eq!((columns(&app).len(), app.active_column), (2, 0));
    }

    #[test]
    fn alt_a_broadcasts_input_to_the_visible_panes() {
        let mut app = app_with_two_columns();
        app.sessions.insert(SessionKey::ssh(3), SessionState::Alive);
        let (db1, dev) = (SessionKey::ssh(2), SessionKey::ssh(3));
        assert_eq!(app.input_targets(dev), [dev]);
        app.on_key(alt('a'));
        assert!(app.broadcast && app.request.is_none());
        // The key still targets the active pane; the loop fans it out.
        app.on_key(ch('x'));
        assert_eq!(app.request.take(), Some(Request::Input(dev, ch('x'))));
        assert_eq!(app.input_targets(dev), [dev, db1]);
        // Ended sessions, history mode and other kinds are left out.
        app.history_sessions.insert(db1);
        assert_eq!(app.input_targets(dev), [dev]);
        app.history_sessions.clear();
        assert_eq!(
            app.input_targets(SessionKey::sftp(3)),
            [SessionKey::sftp(3)]
        );
        app.sessions.insert(db1, SessionState::Ended);
        assert_eq!(app.input_targets(dev), [dev]);
        app.sessions.insert(db1, SessionState::Alive);
        // Full screen shows a single pane.
        app.on_key(alt('f'));
        assert_eq!(app.input_targets(dev), [dev]);
        app.on_key(alt('f'));
        app.on_key(alt('a'));
        assert!(!app.broadcast);
        assert_eq!(app.input_targets(dev), [dev]);
    }

    #[test]
    fn broadcast_needs_panes_and_stops_without_them() {
        let mut app = app_with_sessions();
        app.on_key(alt('a'));
        assert!(!app.broadcast && app.status.as_ref().is_some_and(|s| s.error));
        app.on_key(ch(' '));
        app.on_key(alt('a'));
        assert!(app.broadcast);
        app.on_key(alt('w'));
        assert!(app.columns.is_empty() && !app.broadcast);
    }

    #[test]
    fn alt_l_needs_a_column() {
        let mut app = app_with_sessions();
        app.on_key(alt('l'));
        assert_eq!(app.focus, Focus::List);
    }

    #[test]
    fn alt_n_p_switch_the_session_of_the_pane() {
        let mut app = app_with_sessions();
        app.on_key(ch(' '));
        app.on_key(alt('n'));
        assert_eq!(columns(&app), ["dev"]);
        app.on_key(alt('p'));
        assert_eq!(columns(&app), ["db1"]);
        // Sessions visible in another pane are skipped.
        let mut app = app_with_two_columns();
        app.on_key(alt('n'));
        assert_eq!(columns(&app), ["db1", "dev"]);
        // In the list, Alt-j/k move the selection between sessions.
        app.on_key(alt('h'));
        app.on_key(alt('h'));
        app.on_key(alt('j'));
        assert_eq!(app.selected_host().unwrap().id, 3);
    }

    fn active(app: &App) -> (usize, usize) {
        (app.active_column, app.active_row)
    }

    #[test]
    fn alt_shift_j_stacks_the_pane_below_its_right_neighbour() {
        let mut app = app_with_two_columns();
        app.on_key(alt('h'));
        app.on_key(alt('J'));
        assert_eq!(columns(&app), ["dev/db1"]);
        assert_eq!(active(&app), (0, 1));
        // The last column goes below the one on its left.
        let mut app = app_with_two_columns();
        app.on_key(alt('J'));
        assert_eq!((columns(&app), active(&app)), (names(&["db1/dev"]), (0, 1)));
        // A single column has nowhere to go.
        app.on_key(alt('J'));
        assert_eq!(columns(&app), ["db1/dev"]);
    }

    #[test]
    fn alt_shift_k_takes_the_pane_out_and_alt_j_k_move_between_panes() {
        let mut app = app_with_two_columns();
        app.on_key(alt('J'));
        app.on_key(alt('k'));
        assert_eq!(active(&app), (0, 0));
        assert_eq!(app.selected_host().unwrap().data.alias, "db1");
        app.on_key(alt('j'));
        assert_eq!(active(&app), (0, 1));
        app.on_key(alt('j'));
        assert_eq!(active(&app), (0, 1));
        app.on_key(alt('K'));
        assert_eq!(
            (columns(&app), active(&app)),
            (names(&["db1", "dev"]), (1, 0))
        );
        // Already alone in its column: nothing to do.
        app.on_key(alt('K'));
        assert_eq!(columns(&app), ["db1", "dev"]);
    }

    #[test]
    fn alt_minus_opens_a_pane_below_the_last_column() {
        let mut app = app_with_two_columns();
        app.on_key(alt('h'));
        app.on_key(alt('h'));
        app.on_key(ch('g'));
        app.on_key(ch('g'));
        app.on_key(alt('-'));
        assert_eq!(
            (columns(&app), active(&app)),
            (names(&["db1", "dev/web1"]), (1, 1))
        );
        assert!(
            matches!(&app.request, Some(Request::OpenSession(h, SessionKind::Ssh)) if h.id == 1)
        );
        // With no columns it opens the first one.
        let mut app = self::app();
        app.on_key(alt('-'));
        assert_eq!(columns(&app), ["web1"]);
    }

    #[test]
    fn closing_a_stacked_pane_gives_its_space_to_the_others() {
        let mut app = app_with_two_columns();
        app.on_key(alt('J'));
        app.on_key(alt('w'));
        assert_eq!(
            (columns(&app), active(&app), app.focus),
            (names(&["db1"]), (0, 0), Focus::Terminal)
        );
    }

    #[test]
    fn panes_need_a_minimum_height() {
        let mut app = app_with_two_columns();
        app.columns_area = Rect::new(30, 0, 100, 12);
        app.on_key(alt('J'));
        assert_eq!(columns(&app), ["db1/dev"]);
        app.on_key(alt('h'));
        app.on_key(ch('g'));
        app.on_key(ch('g'));
        app.on_key(alt('-'));
        assert_eq!(columns(&app), ["db1/dev"]);
        assert!(app.status.as_ref().unwrap().error);
    }

    #[test]
    fn moving_between_columns_keeps_the_row() {
        let mut app = app_with_two_columns();
        app.on_key(alt('h'));
        app.on_key(alt('h'));
        app.on_key(ch('g'));
        app.on_key(ch('g'));
        app.on_key(alt('-'));
        // Columns: db1 | dev/web1, focus on web1 (1, 1).
        app.on_key(alt('h'));
        assert_eq!(active(&app), (0, 0));
        app.on_key(alt('l'));
        assert_eq!(active(&app), (1, 0));
    }

    #[test]
    fn alt_w_closes_columns_but_keeps_sessions() {
        let mut app = app_with_two_columns();
        app.on_key(alt('w'));
        assert_eq!(
            (columns(&app), app.active_column, app.focus),
            (names(&["db1"]), 0, Focus::Terminal)
        );
        assert!(app.sessions.contains_key(&SessionKey::ssh(3)));
        assert_eq!(app.request, None);
        app.on_key(alt('w'));
        assert!(app.columns.is_empty());
        assert_eq!(app.focus, Focus::List);
    }

    #[test]
    fn zoom_and_move_columns() {
        let mut app = app_with_two_columns();
        app.on_key(alt('H'));
        assert_eq!(
            (columns(&app), app.active_column),
            (names(&["dev", "db1"]), 0)
        );
        app.on_key(alt('L'));
        assert_eq!(
            (columns(&app), app.active_column),
            (names(&["db1", "dev"]), 1)
        );
        app.on_key(alt('z'));
        assert!(app.zoomed);
        app.on_key(alt('h'));
        assert!(app.zoomed && app.active_column == 0);
        app.on_key(alt('h'));
        assert!(!app.zoomed);
        assert_eq!(app.focus, Focus::List);
    }

    #[test]
    fn alt_f_toggles_full_screen_and_alt_arrows_move() {
        let mut app = app_with_two_columns();
        app.on_key(alt('f'));
        assert!(app.zoomed);
        app.on_key(alt('f'));
        assert!(!app.zoomed);
        assert_eq!(app.request, None);
        let alt_key = |code| KeyEvent::new(code, KeyModifiers::ALT);
        app.on_key(alt_key(KeyCode::Left));
        assert_eq!(app.active_column, 0);
        app.on_key(alt_key(KeyCode::Right));
        assert_eq!(app.active_column, 1);
        app.on_key(alt_key(KeyCode::Left));
        app.on_key(alt_key(KeyCode::Left));
        assert_eq!(app.focus, Focus::List);
        // Alt-f in the list doesn't run the full-screen ssh of `f`.
        app.on_key(alt('f'));
        assert_eq!(app.request, None);
        assert!(app.zoomed);
    }

    #[test]
    fn splitting_respects_the_minimum_width() {
        let mut app = app_with_sessions();
        app.columns_area = Rect::new(30, 0, 90, 30);
        app.on_key(alt('v'));
        app.on_key(alt('h'));
        app.on_key(ch('j'));
        app.on_key(alt('v'));
        app.on_key(alt('h'));
        app.on_key(alt('h'));
        app.on_key(ch('g'));
        app.on_key(ch('g'));
        app.on_key(alt('v'));
        assert_eq!(columns(&app), ["db1", "dev"]);
        assert!(app.status.as_ref().unwrap().error);
    }
}
