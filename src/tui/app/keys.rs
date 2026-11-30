//! Keyboard: `on_key` dispatches by mode to each module's handler; the
//! normal mode, the Alt shortcuts (panes, from anywhere), the focused
//! terminal and pasting live here.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::layouts::MAX_LAYOUT_NAME;
use super::{App, External, Focus, HelpState, ListTab, Mode, Request, SessionKind, SessionState};
use crate::keys::Action;
use crate::tui::form::{self, FormKind};

impl App {
    /// Pane shortcuts (`keys::Keymap`, Alt keys by default), from anywhere;
    /// returns false if `key` isn't one of them.
    fn on_alt_key(&mut self, key: KeyEvent) -> bool {
        let Some(action) = self.keymap.action(key) else {
            return false;
        };
        let in_terminal = self.focus == Focus::Terminal;
        let stacked = in_terminal && self.stacked;
        let (column, row) = (self.active_column, self.active_row);
        match action {
            // Panes one under the other: down/right (and up) go through all of
            // them, left back to the list.
            Action::FocusDown | Action::FocusRight if stacked => self.focus_stacked(true),
            Action::FocusUp if stacked => self.focus_stacked(false),
            // Focus, like vim; the list is the leftmost column.
            Action::FocusLeft if in_terminal && !stacked && column > 0 => {
                self.focus_pane(column - 1, row);
            }
            Action::FocusLeft => self.focus_list(),
            Action::FocusRight if in_terminal => self.focus_pane(column + 1, row),
            Action::FocusRight => self.focus_pane(0, row),
            Action::FocusDown if in_terminal => self.focus_pane(column, row + 1),
            Action::FocusUp if in_terminal => self.focus_pane(column, row.saturating_sub(1)),
            // In the list: the next / previous connection with a session.
            Action::FocusDown => self.switch_session(true),
            Action::FocusUp => self.switch_session(false),
            Action::Column(n) => self.focus_column(usize::from(n.saturating_sub(1))),
            // The session shown in the active pane.
            Action::NextSession => self.cycle_column_session(true),
            Action::PrevSession => self.cycle_column_session(false),
            // In the Tags tab: every connection of the tag, in panes.
            Action::NewColumn if !in_terminal && self.tab == ListTab::Tags => self.open_tag(),
            // Splits: a column on the right, or a pane below the last column.
            Action::NewColumn => self.open_in_column(SessionKind::Ssh, true),
            Action::NewPaneBelow => self.open_below(),
            // History mode for the active pane's session.
            Action::History => self.start_history(),
            Action::ClosePane => self.close_pane(),
            // Full screen for the active pane, inside sshh.
            Action::Zoom => self.toggle_zoom(),
            // Broadcast: what is typed in a pane goes to every visible one.
            Action::Broadcast => self.toggle_broadcast(),
            // Move: the column, or stack / unstack the pane.
            Action::MoveColumnLeft if in_terminal => self.move_column(false),
            Action::MoveColumnRight if in_terminal => self.move_column(true),
            Action::Stack if in_terminal => self.stack_pane(),
            Action::Unstack if in_terminal => self.unstack_pane(),
            Action::MoveColumnLeft | Action::MoveColumnRight | Action::Stack | Action::Unstack => {}
        }
        true
    }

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
            Mode::Form(_) => self.on_form_key(key),
            Mode::ConfirmDelete { .. }
            | Mode::ConfirmDeleteLayout { .. }
            | Mode::ConfirmClose { .. }
            | Mode::ConfirmQuit { .. }
            | Mode::ConfirmCloseAll { .. } => self.on_confirm_key(key),
            Mode::LayoutName { .. } => self.on_layout_name_key(key, ctrl),
            Mode::Themes(_) => self.on_themes_key(key, ctrl),
            _ if ctrl && key.code == KeyCode::Char('c') => self.quit(),
            Mode::Help(_) => self.on_help_key(key, ctrl),
            Mode::Search => self.on_search_key(key, ctrl),
            Mode::Normal => self.on_normal_key(key, ctrl),
        }
    }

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
                    self.request = Some(Request::Pin {
                        id: host.id,
                        pinned: !host.data.pinned,
                    });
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
        let next = if forward {
            current + 1
        } else {
            current + panes.len() - 1
        };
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

    fn double_key(&mut self, c: char) {
        match c {
            'g' => self.select(0),
            'd' => {
                if let Some(host) = self.selected_host() {
                    self.mode = Mode::ConfirmDelete {
                        alias: host.data.alias.clone(),
                    };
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

#[cfg(test)]
mod tests {
    use ratatui::layout::Rect;

    use super::*;
    use crate::tui::app::test_support::*;
    use crate::tui::app::{Outcome, SessionKey};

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
    fn alt_s_enters_history_mode_and_routes_keys_to_it() {
        let mut app = app_with_sessions();
        app.on_key(alt('s'));
        assert_eq!(app.request, None, "no column open");
        app.on_key(ch(' '));
        app.on_key(alt('h'));
        app.on_key(alt('s'));
        assert_eq!(
            (app.focus, app.request.take()),
            (
                Focus::Terminal,
                Some(Request::StartHistory(SessionKey::ssh(2)))
            )
        );
        // The loop reports the session is in history mode: keys go there.
        app.history_sessions.insert(SessionKey::ssh(2));
        app.on_key(ch('k'));
        assert_eq!(
            app.request.take(),
            Some(Request::HistoryKey(SessionKey::ssh(2), ch('k')))
        );
        app.on_key(alt('s'));
        assert_eq!(app.request, None);
        app.history_sessions.clear();
        app.on_key(ch('k'));
        assert_eq!(
            app.request.take(),
            Some(Request::Input(SessionKey::ssh(2), ch('k')))
        );
    }

    #[test]
    fn terminal_focus_sends_keys_to_the_active_column() {
        let mut app = app_with_sessions();
        app.on_key(ch(' '));
        for k in [
            ch('q'),
            ctrl('c'),
            key(KeyCode::Esc),
            ch('/'),
            key(KeyCode::Tab),
        ] {
            app.on_key(k);
            assert_eq!(
                app.request.take(),
                Some(Request::Input(SessionKey::ssh(2), k))
            );
        }
        assert_eq!(app.outcome, None);
        app.on_paste("ls\n");
        assert_eq!(
            app.request.take(),
            Some(Request::Paste(SessionKey::ssh(2), "ls\n".into()))
        );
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
        assert_eq!(
            app.request.take(),
            Some(Request::Input(SessionKey::ssh(2), key(KeyCode::Tab)))
        );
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

    #[test]
    fn remapped_pane_keys() {
        use crate::keys::{KeyList, Keymap};
        use crate::tui::app::{help_lines, key_label};
        let config = [("zoom".to_string(), KeyList::One("ctrl-alt-z".into()))]
            .into_iter()
            .collect();
        let mut app = app_with_two_columns();
        app.keymap = Keymap::from_config(&config).0;
        app.focus_pane(0, 0);
        // The old key is free: it goes to the session.
        app.on_key(alt('f'));
        assert!(!app.zoomed);
        assert!(matches!(app.request.take(), Some(Request::Input(..))));
        app.on_key(KeyEvent::new(
            KeyCode::Char('z'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        ));
        assert!(app.zoomed);
        // The help and the footer show the new key.
        assert_eq!(key_label(&app.keymap, "Alt-f / Alt-z"), "Ctrl-Alt-z");
        assert_eq!(key_label(&app.keymap, "Alt-hjkl"), "Alt-hjkl");
        assert!(
            help_lines(&app.keymap)
                .iter()
                .any(|(k, _)| k == "Ctrl-Alt-z")
        );
    }
}
