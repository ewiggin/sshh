//! Actions on connections (connect, run, edit, close, quit), the form and
//! the confirmation dialogs.

use ratatui::crossterm::event::{KeyCode, KeyEvent};

use super::{App, External, Focus, Mode, Outcome, Request, SessionKind, SessionState};
use crate::model::HostData;
use crate::tui::form::{Form, FormEvent, FormKind};

impl App {
    /// Space: shows the selected connection in the active column.
    pub(super) fn connect_selected(&mut self) {
        self.open_in_column(SessionKind::Ssh, false);
    }

    pub(super) fn quit(&mut self) {
        match self.alive_sessions() {
            0 => self.outcome = Some(Outcome::Quit),
            sessions => self.mode = Mode::ConfirmQuit { sessions },
        }
    }

    pub(super) fn open_form(&mut self, kind: FormKind, focus: usize) {
        let data = match kind {
            FormKind::Edit(_) => match self.selected_host() {
                Some(host) => host.data.clone(),
                None => return,
            },
            _ => HostData::default(),
        };
        self.mode = Mode::Form(Box::new(Form::new(kind, &data).focus(focus)));
    }

    pub(super) fn run_selected(&mut self, program: External) {
        if let Some(host) = self.selected_host() {
            self.request = Some(Request::External {
                program,
                host: Box::new(host.clone()),
            });
        }
    }

    /// Closes the selected connection's sessions (asking first if one is alive).
    pub(super) fn close_selected(&mut self) {
        let Some(host) = self.selected_host() else {
            return;
        };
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
    pub(super) fn close_all(&mut self) {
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

    pub(super) fn edit_selected(&mut self, focus: usize) {
        if let Some(id) = self.selected_host().map(|h| h.id) {
            self.open_form(FormKind::Edit(id), focus);
        }
    }

    /// Keys in the add/edit form.
    pub(super) fn on_form_key(&mut self, key: KeyEvent) {
        let Mode::Form(form) = &mut self.mode else {
            return;
        };
        match form.on_key(key) {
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
                    self.request = Some(Request::Save {
                        id,
                        data: Box::new(data),
                    });
                }
            }
        }
    }

    /// Keys in a confirmation dialog: `y`/`Y` confirms, any other key cancels.
    pub(super) fn on_confirm_key(&mut self, key: KeyEvent) {
        let mode = std::mem::replace(&mut self.mode, Mode::Normal);
        if !matches!(key.code, KeyCode::Char('y' | 'Y')) {
            return;
        }
        match mode {
            Mode::ConfirmDelete { alias } => self.request = Some(Request::Delete { alias }),
            Mode::ConfirmDeleteLayout { name } => self.request = Some(Request::DeleteLayout(name)),
            Mode::ConfirmClose { id, .. } => {
                self.request = Some(Request::CloseSessions(id));
                self.remove_columns_of_host(id);
                self.focus = Focus::List;
            }
            Mode::ConfirmQuit { .. } => self.outcome = Some(Outcome::Quit),
            Mode::ConfirmCloseAll { .. } => self.close_all(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::app::SessionKey;
    use crate::tui::app::test_support::*;
    use crate::tui::form;

    #[test]
    fn x_closes_every_session_of_the_connection() {
        let mut app = app_with_sessions();
        app.on_key(ch(' '));
        app.on_key(alt('h'));
        app.on_key(ch('s'));
        app.sessions
            .insert(SessionKey::sftp(2), SessionState::Alive);
        app.on_key(alt('h'));
        app.on_key(alt('h'));
        app.on_key(ch('x'));
        app.on_key(ch('y'));
        assert_eq!(app.request, Some(Request::CloseSessions(2)));
        assert!(app.columns.is_empty());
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
        assert_eq!(
            app.request,
            Some(Request::Delete {
                alias: "db1".into()
            })
        );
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
    fn ended_session_reconnects_on_enter() {
        let mut app = app_with_sessions();
        app.on_key(ch('j'));
        app.on_key(ch(' '));
        app.request = None;
        app.on_key(ch('a'));
        assert_eq!(app.request, None);
        app.on_key(key(KeyCode::Enter));
        assert!(
            matches!(&app.request, Some(Request::OpenSession(h, SessionKind::Ssh)) if h.id == 3)
        );
        app.request = None;
        app.on_key(ch(' '));
        assert!(
            matches!(&app.request, Some(Request::OpenSession(h, SessionKind::Ssh)) if h.id == 3)
        );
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
        let Mode::Form(form) = &app.mode else {
            panic!("no form")
        };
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
        let Mode::Form(form) = &app.mode else {
            panic!("no form")
        };
        assert_eq!(form.error.as_deref(), Some("already exists"));
    }
}
