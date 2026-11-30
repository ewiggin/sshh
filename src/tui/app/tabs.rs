//! Tabs of the list pane (Connections, Tags, Layouts) and the keys shared
//! by the Tags and Layouts tabs.

use ratatui::crossterm::event::{KeyCode, KeyEvent};

use super::{App, Focus, Mode, Request};

/// Tabs of the list pane.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ListTab {
    #[default]
    Connections,
    Tags,
    Layouts,
}

impl ListTab {
    pub const ALL: [Self; 3] = [Self::Connections, Self::Tags, Self::Layouts];
}

impl App {
    /// Selects a row of the Tags or Layouts tab.
    pub(super) fn select_side(&mut self, index: usize) {
        match self.tab {
            ListTab::Layouts => self.select_layout(index),
            _ => self.select_tag(index),
        }
    }

    pub(super) fn move_side_by(&mut self, delta: isize) {
        let table = if self.tab == ListTab::Layouts {
            &self.layout_table
        } else {
            &self.tag_table
        };
        let current = table.selected().unwrap_or(0) as isize;
        self.select_side(current.saturating_add(delta).max(0) as usize);
    }

    pub(super) fn set_tab(&mut self, tab: ListTab) {
        self.tab = tab;
        self.mode = Mode::Normal;
        self.focus = Focus::List;
        self.detail_scroll = 0;
    }

    pub(super) fn switch_tab(&mut self, forward: bool) {
        let tabs = ListTab::ALL;
        let current = tabs.iter().position(|t| *t == self.tab).unwrap_or(0);
        let next = if forward {
            current + 1
        } else {
            current + tabs.len() - 1
        };
        self.set_tab(tabs[next % tabs.len()]);
    }

    /// Keys of the Tags and Layouts tabs; returns false for the general keys
    /// they let through.
    pub(super) fn on_side_key(&mut self, key: KeyEvent, ctrl: bool, pending: Option<char>) -> bool {
        let page = self.page();
        let layouts = self.tab == ListTab::Layouts;
        match key.code {
            KeyCode::Char(' ') | KeyCode::Enter if layouts => self.open_layout(),
            KeyCode::Char(' ') | KeyCode::Enter => self.apply_tag(),
            KeyCode::Esc => self.tab = ListTab::Connections,
            KeyCode::Char('d') if ctrl => self.move_side_by(page / 2),
            KeyCode::Char('u') if ctrl => self.move_side_by(-page / 2),
            KeyCode::Char('f') if ctrl => self.move_side_by(page),
            KeyCode::Char('b') if ctrl => self.move_side_by(-page),
            KeyCode::Char('j') | KeyCode::Down => self.move_side_by(1),
            KeyCode::Char('k') | KeyCode::Up => self.move_side_by(-1),
            KeyCode::Char('G') | KeyCode::End => self.move_side_by(isize::MAX),
            KeyCode::Home => self.select_side(0),
            KeyCode::PageDown => self.move_side_by(page),
            KeyCode::PageUp => self.move_side_by(-page),
            KeyCode::Char('g') if pending == Some('g') => self.select_side(0),
            KeyCode::Char('g') => self.pending = Some('g'),
            KeyCode::Char('a') if layouts => self.name_layout(),
            KeyCode::Char('r') if layouts => self.rename_layout(),
            KeyCode::Char('*') if layouts => {
                if let Some(layout) = self.selected_layout() {
                    let name = (!layout.default).then(|| layout.name.clone());
                    self.request = Some(Request::DefaultLayout(name));
                }
            }
            KeyCode::Char('d') if layouts && pending == Some('d') => {
                if let Some(layout) = self.selected_layout() {
                    self.mode = Mode::ConfirmDeleteLayout {
                        name: layout.name.clone(),
                    };
                }
            }
            KeyCode::Char('d') if layouts => self.pending = Some('d'),
            KeyCode::Char('q' | '?' | '/' | '[' | ']' | 'a' | 'R')
            | KeyCode::Tab
            | KeyCode::BackTab => {
                return false;
            }
            // Connection actions don't apply here.
            _ => {}
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::app::test_support::*;

    #[test]
    fn tags_tab_ignores_connection_actions() {
        let mut app = app();
        app.on_key(ch(']'));
        for k in [
            ch('x'),
            ch('e'),
            ch('f'),
            ch('d'),
            ch('d'),
            ch('y'),
            ch('y'),
        ] {
            app.on_key(k);
        }
        assert!(matches!(app.mode, Mode::Normal));
        assert_eq!(app.request, None);
        app.on_key(key(KeyCode::Esc));
        assert_eq!(app.tab, ListTab::Connections);
        // `/` from the Tags tab searches the connections.
        app.on_key(ch(']'));
        app.on_key(ch('/'));
        assert!(matches!(app.mode, Mode::Search));
        assert_eq!(app.tab, ListTab::Connections);
    }
}
