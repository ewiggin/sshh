//! Layouts tab: saved pane arrangements, the default one and the panes
//! restored at startup.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::{App, Focus, Mode, Request, SessionKey, SessionKind};
use crate::db::Layout;

/// Longest layout name accepted by the prompt.
pub(super) const MAX_LAYOUT_NAME: usize = 40;

impl App {
    /// Replaces the layouts (after saving or deleting one), selecting `name`
    /// or, failing that, the same position.
    pub fn set_layouts(&mut self, layouts: Vec<Layout>, name: Option<&str>) {
        let index = name.and_then(|name| layouts.iter().position(|l| l.name == name));
        self.layouts = layouts;
        self.select_layout(index.unwrap_or_else(|| self.layout_table.selected().unwrap_or(0)));
    }

    pub fn selected_layout(&self) -> Option<&Layout> {
        self.layouts.get(self.layout_table.selected()?)
    }

    pub(super) fn select_layout(&mut self, index: usize) {
        let selected = self
            .layouts
            .len()
            .checked_sub(1)
            .map(|last| index.min(last));
        if selected != self.layout_table.selected() {
            self.detail_scroll = 0;
        }
        self.layout_table.select(selected);
    }

    /// `a` in the Layouts tab: asks for a name to save the panes under.
    pub(super) fn name_layout(&mut self) {
        if self.columns.is_empty() {
            self.error("No panes to save: open some connections first");
        } else {
            self.mode = Mode::LayoutName {
                name: String::new(),
                rename: None,
            };
        }
    }

    /// `r` in the Layouts tab: asks for a new name for the selected layout.
    pub(super) fn rename_layout(&mut self) {
        if let Some(layout) = self.selected_layout() {
            let name = layout.name.clone();
            self.mode = Mode::LayoutName {
                name: name.clone(),
                rename: Some(name),
            };
        }
    }

    /// Space on a layout: replaces the panes with the saved ones, opening the
    /// sessions that aren't alive. The sessions of the panes it replaces keep
    /// running.
    pub(super) fn open_layout(&mut self) {
        let Some(layout) = self.selected_layout().cloned() else {
            return;
        };
        self.place_layout(&layout, true);
    }

    /// The TUI just started: shows the panes of `layout` (the default one, or
    /// those of the last session) without connecting them.
    pub fn restore_layout(&mut self, layout: &Layout) {
        self.place_layout(layout, false);
    }

    /// Shows the panes of a layout (rearranged if they don't fit) and, with
    /// `connect`, asks for the sessions that aren't open.
    pub(super) fn place_layout(&mut self, layout: &Layout, connect: bool) {
        // The hidden layout of the last session has no name.
        let what = if layout.name.is_empty() {
            "The panes of the last session".to_string()
        } else {
            format!("Layout '{}'", layout.name)
        };
        let mut columns: Vec<Vec<SessionKey>> = layout
            .columns
            .iter()
            .map(|panes| {
                let keys = panes.iter().map(|&(host, sftp)| SessionKey {
                    host,
                    kind: if sftp {
                        SessionKind::Sftp
                    } else {
                        SessionKind::Ssh
                    },
                });
                keys.filter(|k| self.host(k.host).is_some())
                    .collect::<Vec<_>>()
            })
            .filter(|panes| !panes.is_empty())
            .collect();
        let total: usize = columns.iter().map(Vec::len).sum();
        if total == 0 {
            self.error(format!("{what} has no connections left"));
            return;
        }
        let max_panes = self.max_panes_per_column();
        let fits = match self.stacked_capacity() {
            Some(capacity) => total <= capacity,
            None => {
                columns.len() <= self.max_columns()
                    && columns.iter().all(|panes| panes.len() <= max_panes)
            }
        };
        if !fits {
            columns = self.grid(columns.into_iter().flatten().collect());
        }
        let shown: usize = columns.iter().map(Vec::len).sum();
        if connect {
            self.show_panes(columns);
        } else {
            self.columns = columns;
            self.zoomed = false;
            self.focus = Focus::List;
            self.active_column = 0;
            self.active_row = 0;
        }
        let open = if connect {
            "open"
        } else {
            "restored · Enter connects a pane"
        };
        let only = if layout.name.is_empty() { "" } else { "its " };
        if shown < total {
            self.error(format!("{what}: only {shown} of {only}{total} panes fit"));
        } else if !fits {
            self.info(format!("{what} {open}, rearranged to fit"));
        } else {
            self.info(format!("{what} {open}"));
        }
    }

    /// The open panes, as a layout stores them.
    pub fn pane_layout(&self) -> Vec<Vec<(i64, bool)>> {
        self.columns
            .iter()
            .map(|panes| {
                panes
                    .iter()
                    .map(|k| (k.host, k.kind == SessionKind::Sftp))
                    .collect()
            })
            .collect()
    }

    /// Keys in the prompt for the name to save the panes under (or the new
    /// name of a layout).
    pub(super) fn on_layout_name_key(&mut self, key: KeyEvent, ctrl: bool) {
        let Mode::LayoutName { name, rename } = &mut self.mode else {
            return;
        };
        match key.code {
            KeyCode::Esc => self.mode = Mode::Normal,
            KeyCode::Char('c') if ctrl => self.mode = Mode::Normal,
            KeyCode::Enter if !name.trim().is_empty() && rename.is_some() => {
                let (from, to) = (rename.take().unwrap_or_default(), name.trim().to_string());
                if from != to {
                    self.request = Some(Request::RenameLayout { from, to });
                }
                self.mode = Mode::Normal;
            }
            KeyCode::Enter if !name.trim().is_empty() => {
                let columns = self
                    .columns
                    .iter()
                    .map(|panes| {
                        panes
                            .iter()
                            .map(|k| (k.host, k.kind == SessionKind::Sftp))
                            .collect()
                    })
                    .collect();
                self.request = Some(Request::SaveLayout(Layout {
                    name: name.trim().to_string(),
                    columns,
                    default: false,
                }));
                self.mode = Mode::Normal;
            }
            KeyCode::Backspace => {
                name.pop();
            }
            KeyCode::Char(c)
                if !ctrl
                    && !key.modifiers.contains(KeyModifiers::ALT)
                    && name.chars().count() < MAX_LAYOUT_NAME =>
            {
                name.push(c);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use ratatui::layout::Rect;

    use super::*;
    use crate::tui::app::ListTab;
    use crate::tui::app::test_support::*;

    #[test]
    fn layouts_tab_saves_the_panes_under_a_name() {
        let mut app = app();
        app.on_key(ch('['));
        assert_eq!(app.tab, ListTab::Layouts);
        // Nothing to save without panes.
        app.on_key(ch('a'));
        assert!(matches!(app.mode, Mode::Normal) && app.status.as_ref().is_some_and(|s| s.error));

        let mut app = app_with_two_columns();
        app.on_key(alt('h'));
        app.on_key(alt('h'));
        app.on_key(ch('['));
        app.on_key(ch('a'));
        // An empty name isn't accepted; Esc cancels.
        app.on_key(key(KeyCode::Enter));
        assert!(matches!(&app.mode, Mode::LayoutName { name, rename: None } if name.is_empty()));
        for c in " opx".chars() {
            app.on_key(ch(c));
        }
        app.on_key(key(KeyCode::Backspace));
        app.on_paste("s\n");
        app.on_key(key(KeyCode::Enter));
        let saved = Layout {
            name: "ops".into(),
            columns: vec![vec![(2, false)], vec![(3, false)]],
            default: false,
        };
        assert_eq!(app.request.take(), Some(Request::SaveLayout(saved)));
        assert!(matches!(app.mode, Mode::Normal));
        app.on_key(ch('a'));
        app.on_key(key(KeyCode::Esc));
        assert!(matches!(app.mode, Mode::Normal) && app.request.is_none());
    }

    #[test]
    fn startup_restores_the_panes_without_connecting() {
        let mut app = app_with_sessions();
        app.columns.clear();
        app.request = None;
        app.restore_layout(&layout());
        // Same panes as opening the layout, but no sessions are requested
        // and the list keeps the focus.
        assert_eq!(columns(&app), ["web1/db1", "dev"]);
        assert_eq!(app.request, None);
        assert_eq!(app.focus, Focus::List);
        assert!(
            app.status
                .as_ref()
                .is_some_and(|s| s.text.contains("Enter connects"))
        );
        let last = Layout {
            name: String::new(),
            ..layout()
        };
        app.restore_layout(&last);
        assert!(
            app.status
                .as_ref()
                .is_some_and(|s| s.text.starts_with("The panes of the last session restored"))
        );
    }

    #[test]
    fn star_toggles_the_default_layout() {
        let mut app = app();
        app.set_layouts(vec![layout()], None);
        app.on_key(ch('['));
        app.on_key(ch('*'));
        assert_eq!(
            app.request.take(),
            Some(Request::DefaultLayout(Some("ops".into())))
        );
        app.set_layouts(
            vec![Layout {
                default: true,
                ..layout()
            }],
            None,
        );
        app.on_key(ch('*'));
        assert_eq!(app.request.take(), Some(Request::DefaultLayout(None)));
        // On a connection it pins it; on a tag it does nothing.
        app.on_key(key(KeyCode::Esc));
        app.on_key(ch('*'));
        assert_eq!(
            app.request.take(),
            Some(Request::Pin {
                id: 1,
                pinned: true
            })
        );
        app.on_key(ch(']'));
        assert_eq!(app.tab, ListTab::Tags);
        app.on_key(ch('*'));
        assert_eq!(app.request, None);
    }

    #[test]
    fn space_on_a_layout_restores_its_panes() {
        let mut app = app_with_sessions();
        app.set_layouts(vec![layout()], None);
        app.on_key(ch('['));
        app.on_key(ch(' '));
        assert_eq!(columns(&app), ["web1/db1", "dev"]);
        assert_eq!(app.columns[0][1], SessionKey::sftp(2));
        assert_eq!(
            (app.focus, app.active_column, app.active_row),
            (Focus::Terminal, 0, 0)
        );
        // db1's live session is ssh, not the sftp one of the layout.
        let Some(Request::OpenSessions(missing)) = app.request.take() else {
            panic!("no sessions requested")
        };
        let missing: Vec<(i64, SessionKind)> = missing.iter().map(|(h, k)| (h.id, *k)).collect();
        assert_eq!(
            missing,
            [
                (1, SessionKind::Ssh),
                (2, SessionKind::Sftp),
                (3, SessionKind::Ssh)
            ]
        );

        // Too small for the saved shape: rearranged, or cut.
        let mut app = app_with_sessions();
        app.set_layouts(vec![layout()], None);
        app.columns_area = Rect::new(0, 0, 60, 18);
        app.on_key(ch('['));
        app.on_key(ch(' '));
        assert_eq!(columns(&app), ["web1/db1/dev"]);
        assert!(app.status.as_ref().is_some_and(|s| !s.error));
        app.on_key(alt('h'));
        app.columns_area = Rect::new(0, 0, 60, 12);
        app.on_key(ch(' '));
        assert_eq!(columns(&app), ["web1/db1"]);
        assert!(app.status.as_ref().is_some_and(|s| s.error));
    }

    #[test]
    fn r_renames_a_layout() {
        let mut app = app();
        app.set_layouts(vec![layout()], None);
        app.on_key(ch('['));
        app.on_key(ch('r'));
        assert!(
            matches!(&app.mode, Mode::LayoutName { name, rename: Some(r) } if name == "ops" && r == "ops")
        );
        // The same name changes nothing.
        app.on_key(key(KeyCode::Enter));
        assert!(matches!(app.mode, Mode::Normal) && app.request.is_none());
        app.on_key(ch('r'));
        for _ in 0..3 {
            app.on_key(key(KeyCode::Backspace));
        }
        app.on_key(key(KeyCode::Enter));
        assert!(matches!(app.mode, Mode::LayoutName { .. }));
        app.on_paste("prod ");
        app.on_key(key(KeyCode::Enter));
        assert_eq!(
            app.request.take(),
            Some(Request::RenameLayout {
                from: "ops".into(),
                to: "prod".into()
            })
        );
        assert!(matches!(app.mode, Mode::Normal));
    }

    #[test]
    fn dd_deletes_a_layout_after_confirming() {
        let mut app = app();
        let empty = Layout {
            name: "old".into(),
            columns: Vec::new(),
            default: false,
        };
        app.set_layouts(vec![empty, layout()], Some("ops"));
        app.on_key(ch('['));
        assert_eq!(app.selected_layout().unwrap().name, "ops");
        app.on_key(ch('d'));
        app.on_key(ch('d'));
        assert!(matches!(&app.mode, Mode::ConfirmDeleteLayout { name } if name == "ops"));
        app.on_key(ch('n'));
        assert_eq!(app.request, None);
        app.on_key(ch('d'));
        app.on_key(ch('d'));
        app.on_key(ch('y'));
        assert_eq!(
            app.request.take(),
            Some(Request::DeleteLayout("ops".into()))
        );
        // A layout whose connections were all deleted opens nothing.
        app.on_key(ch('k'));
        app.on_key(ch(' '));
        assert!(app.columns.is_empty() && app.status.as_ref().is_some_and(|s| s.error));
    }
}
