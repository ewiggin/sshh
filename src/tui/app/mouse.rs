//! Mouse: clicks and the wheel over the list, details and panes, double
//! click, text selection in panes and events for programs that want them.

use std::time::{Duration, Instant};

use ratatui::crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

use super::{App, Focus, ListTab, Mode, Pane, Request, SessionKey, SessionState};

const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// Text selected with the mouse in a pane, in cells (row, column) of its
/// session screen. It stays highlighted until the next click or key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseSelection {
    pub key: SessionKey,
    pub anchor: (u16, u16),
    pub head: (u16, u16),
    /// The button was released (and the text copied).
    pub done: bool,
}

impl MouseSelection {
    /// First and last cell, in reading order.
    pub fn bounds(&self) -> ((u16, u16), (u16, u16)) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }

    /// Columns selected in screen row `row` (end excluded), out of `width`.
    pub fn columns(&self, row: u16, width: u16) -> Option<(u16, u16)> {
        let ((r0, c0), (r1, c1)) = self.bounds();
        if !(r0..=r1).contains(&row) {
            return None;
        }
        let from = if row == r0 { c0 } else { 0 };
        let to = if row == r1 { c1 + 1 } else { width };
        (from < to.min(width)).then_some((from, to.min(width)))
    }
}

impl App {
    pub fn on_mouse(&mut self, mouse: MouseEvent) {
        let pos = Position::new(mouse.column, mouse.row);
        let in_detail = self.detail_area.contains(pos);
        let pane = self
            .pane_areas
            .iter()
            .find(|(_, area)| area.contains(pos))
            .copied();
        let column_key = pane.and_then(|((c, r), _)| self.columns.get(c)?.get(r).copied());
        let in_terminal = column_key.is_some();

        // A program that asked for the mouse (htop, vim…) gets the events over
        // its column, except with Shift (native text selection).
        if matches!(self.mode, Mode::Normal)
            && !mouse.modifiers.contains(KeyModifiers::SHIFT)
            && let (Some(((column, row), area)), Some(id)) = (pane, column_key)
            && self.mouse_sessions.contains(&id)
            && self.sessions.get(&id) == Some(&SessionState::Alive)
        {
            if matches!(mouse.kind, MouseEventKind::Down(_)) {
                self.focus_pane(column, row);
            }
            let relative = MouseEvent {
                column: pos.x - area.x,
                row: pos.y - area.y,
                ..mouse
            };
            self.request = Some(Request::Mouse(id, relative));
            return;
        }
        if self.on_selection_mouse(mouse, pane.zip(column_key)) {
            return;
        }
        match (&mut self.mode, mouse.kind) {
            (Mode::Form(form), MouseEventKind::Down(MouseButton::Left)) => form.on_click(pos),
            (Mode::Form(_) | Mode::ConfirmDelete { .. } | Mode::ConfirmClose { .. }, _) => {}
            (Mode::ConfirmQuit { .. } | Mode::ConfirmCloseAll { .. }, _) => {}
            (Mode::Help(_), MouseEventKind::Down(_)) => self.mode = Mode::Normal,
            (Mode::Help(help), MouseEventKind::ScrollDown) => help.scroll_by(3),
            (Mode::Help(help), MouseEventKind::ScrollUp) => help.scroll_by(-3),
            (Mode::Help(_), _) => {}
            (_, MouseEventKind::ScrollDown | MouseEventKind::ScrollUp)
                if let Some(id) = column_key =>
            {
                let delta = if mouse.kind == MouseEventKind::ScrollUp {
                    3
                } else {
                    -3
                };
                self.request = Some(Request::Scroll(id, delta));
            }
            (_, MouseEventKind::ScrollDown) if in_detail => self.scroll_detail(1),
            (_, MouseEventKind::ScrollUp) if in_detail => self.scroll_detail(-1),
            (_, MouseEventKind::ScrollDown) if self.tab != ListTab::Connections => {
                self.move_side_by(1)
            }
            (_, MouseEventKind::ScrollUp) if self.tab != ListTab::Connections => {
                self.move_side_by(-1)
            }
            (_, MouseEventKind::ScrollDown) => self.move_by(1),
            (_, MouseEventKind::ScrollUp) => self.move_by(-1),
            (_, MouseEventKind::Down(MouseButton::Left)) => {
                let tab = self
                    .tab_areas
                    .iter()
                    .find(|(_, area)| area.contains(pos))
                    .map(|(t, _)| *t);
                if let Some(tab) = tab {
                    if tab != self.tab {
                        self.set_tab(tab);
                    }
                } else if self.search_area.contains(pos) {
                    self.tab = ListTab::Connections;
                    self.mode = Mode::Search;
                } else if let Some(((column, row), _)) = pane.filter(|_| in_terminal) {
                    self.focus_pane(column, row);
                } else if in_detail {
                    self.mode = Mode::Normal;
                    self.focus = Focus::Detail;
                } else if self.rows_area.contains(pos) {
                    let offset = match self.tab {
                        ListTab::Connections => self.table.offset(),
                        ListTab::Tags => self.tag_table.offset(),
                        ListTab::Layouts => self.layout_table.offset(),
                    };
                    self.click_row(offset + usize::from(pos.y - self.rows_area.y));
                }
            }
            _ => {}
        }
    }

    /// Text selection by dragging over a pane (its program doesn't want the
    /// mouse): a click starts it, dragging extends it (clamped to the pane)
    /// and releasing copies it. Returns true if the event was used up.
    fn on_selection_mouse(
        &mut self,
        mouse: MouseEvent,
        under: Option<((Pane, Rect), SessionKey)>,
    ) -> bool {
        let pos = Position::new(mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::Down(_) => {
                self.selection = None;
                if mouse.kind == MouseEventKind::Down(MouseButton::Left)
                    && matches!(self.mode, Mode::Normal)
                    && !mouse.modifiers.contains(KeyModifiers::SHIFT)
                    && let Some(((_, area), key)) = under
                    && self.sessions.contains_key(&key)
                    && !self.history_sessions.contains(&key)
                {
                    let cell = (pos.y - area.y, pos.x - area.x);
                    self.selection = Some(MouseSelection {
                        key,
                        anchor: cell,
                        head: cell,
                        done: false,
                    });
                }
                // The click also focuses the pane.
                false
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let Some(selection) = self.selection.as_mut().filter(|s| !s.done) else {
                    return false;
                };
                let Some((_, area)) = self.pane_areas.iter().find(|((c, r), _)| {
                    self.columns.get(*c).and_then(|col| col.get(*r)) == Some(&selection.key)
                }) else {
                    return true;
                };
                let row = pos.y.clamp(area.y, area.bottom().saturating_sub(1)) - area.y;
                let col = pos.x.clamp(area.x, area.right().saturating_sub(1)) - area.x;
                selection.head = (row, col);
                true
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let Some(selection) = self.selection.as_mut().filter(|s| !s.done) else {
                    return false;
                };
                if selection.anchor == selection.head {
                    // A plain click: nothing selected.
                    self.selection = None;
                } else {
                    selection.done = true;
                    let (start, end) = selection.bounds();
                    self.request = Some(Request::CopySelection(selection.key, start, end));
                }
                true
            }
            _ => false,
        }
    }

    /// A click selects the row; a double click on the same row connects (or,
    /// in the Tags tab, filters by the tag).
    fn click_row(&mut self, row: usize) {
        let rows = match self.tab {
            ListTab::Connections => self.entries.len(),
            ListTab::Tags => self.tags.len(),
            ListTab::Layouts => self.layouts.len(),
        };
        if row >= rows {
            return;
        }
        self.mode = Mode::Normal;
        self.focus = Focus::List;
        match self.tab {
            ListTab::Connections => self.select(row),
            ListTab::Tags | ListTab::Layouts => self.select_side(row),
        }
        let double = self
            .last_click
            .is_some_and(|(r, at)| r == row && at.elapsed() < DOUBLE_CLICK);
        if double {
            self.last_click = None;
            match self.tab {
                ListTab::Connections => self.connect_selected(),
                ListTab::Tags => self.apply_tag(),
                ListTab::Layouts => self.open_layout(),
            }
        } else {
            self.last_click = Some((row, Instant::now()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::app::SessionKind;
    use crate::tui::app::test_support::*;

    #[test]
    fn mouse_goes_to_programs_that_want_it() {
        let mut app = app_with_two_columns();
        app.pane_areas = vec![
            ((0, 0), Rect::new(30, 1, 40, 20)),
            ((1, 0), Rect::new(72, 1, 40, 20)),
        ];
        let at = |kind, column, modifiers| MouseEvent {
            kind,
            column,
            row: 5,
            modifiers,
        };
        let none = KeyModifiers::NONE;
        // db1 (column 1) runs a program that wants the mouse; dev's session ended.
        app.mouse_sessions.insert(SessionKey::ssh(2));
        app.on_mouse(at(MouseEventKind::Down(MouseButton::Left), 35, none));
        assert_eq!(app.active_column, 0);
        // Relative to the column: (35, 5) in a column starting at (30, 1).
        let expected = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 5,
            row: 4,
            modifiers: none,
        };
        assert_eq!(
            app.request.take(),
            Some(Request::Mouse(SessionKey::ssh(2), expected))
        );
        app.on_mouse(at(MouseEventKind::ScrollUp, 35, none));
        assert!(
            matches!(app.request.take(), Some(Request::Mouse(k, _)) if k == SessionKey::ssh(2))
        );
        // With Shift, or without mouse mode, sshh handles it as before.
        app.on_mouse(at(MouseEventKind::ScrollUp, 35, KeyModifiers::SHIFT));
        assert_eq!(
            app.request.take(),
            Some(Request::Scroll(SessionKey::ssh(2), 3))
        );
        app.mouse_sessions.clear();
        app.on_mouse(at(MouseEventKind::ScrollUp, 35, none));
        assert_eq!(
            app.request.take(),
            Some(Request::Scroll(SessionKey::ssh(2), 3))
        );
    }

    #[test]
    fn dragging_over_a_pane_selects_and_copies() {
        let mut app = app_with_two_columns();
        app.pane_areas = vec![
            ((0, 0), Rect::new(30, 1, 40, 20)),
            ((1, 0), Rect::new(72, 1, 40, 20)),
        ];
        let key = app.columns[0][0];
        app.sessions.insert(key, SessionState::Alive);
        let at = |kind, column, row| MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        };
        let left = MouseButton::Left;
        // A plain click focuses the pane and selects nothing.
        app.on_mouse(at(MouseEventKind::Down(left), 35, 5));
        app.on_mouse(at(MouseEventKind::Up(left), 35, 5));
        assert_eq!(
            (app.focus, app.selection, app.request.take()),
            (Focus::Terminal, None, None)
        );
        // Dragging backwards and out of the pane: clamped to its first column.
        app.on_mouse(at(MouseEventKind::Down(left), 35, 5));
        app.on_mouse(at(MouseEventKind::Drag(left), 10, 3));
        let selection = app.selection.unwrap();
        assert_eq!(selection.bounds(), ((2, 0), (4, 5)));
        assert_eq!(selection.columns(2, 40), Some((0, 40)));
        assert_eq!(selection.columns(4, 40), Some((0, 6)));
        assert_eq!(selection.columns(5, 40), None);
        app.on_mouse(at(MouseEventKind::Up(left), 10, 3));
        assert_eq!(
            app.request.take(),
            Some(Request::CopySelection(key, (2, 0), (4, 5)))
        );
        assert!(app.selection.is_some_and(|s| s.done));
        // The next key or click clears it.
        app.on_key(alt('l'));
        assert_eq!(app.selection, None);
        // Not while the program wants the mouse, nor with Shift.
        app.mouse_sessions.insert(key);
        app.on_mouse(at(MouseEventKind::Down(left), 35, 5));
        app.mouse_sessions.clear();
        let shift = MouseEvent {
            modifiers: KeyModifiers::SHIFT,
            ..at(MouseEventKind::Down(left), 35, 5)
        };
        app.on_mouse(shift);
        assert_eq!(app.selection, None);
    }

    #[test]
    fn clicking_a_tab_switches_to_it() {
        let mut app = app();
        app.tab_areas = vec![
            (ListTab::Connections, Rect::new(1, 3, 18, 1)),
            (ListTab::Tags, Rect::new(20, 3, 8, 1)),
        ];
        let click = |column| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row: 3,
            modifiers: KeyModifiers::NONE,
        };
        app.on_mouse(click(22));
        assert_eq!(app.tab, ListTab::Tags);
        app.on_mouse(click(5));
        assert_eq!(app.tab, ListTab::Connections);
    }

    #[test]
    fn mouse_on_columns() {
        let mut app = app_with_two_columns();
        app.pane_areas = vec![
            ((0, 0), Rect::new(30, 1, 40, 20)),
            ((1, 0), Rect::new(72, 1, 40, 20)),
        ];
        let at = |kind, column| MouseEvent {
            kind,
            column,
            row: 5,
            modifiers: KeyModifiers::NONE,
        };
        app.on_mouse(at(MouseEventKind::ScrollUp, 35));
        assert_eq!(
            app.request.take(),
            Some(Request::Scroll(SessionKey::ssh(2), 3))
        );
        app.on_mouse(at(MouseEventKind::ScrollDown, 80));
        assert_eq!(
            app.request.take(),
            Some(Request::Scroll(SessionKey::ssh(3), -3))
        );
        app.on_mouse(at(MouseEventKind::Down(MouseButton::Left), 35));
        assert_eq!((app.focus, app.active_column), (Focus::Terminal, 0));
    }

    #[test]
    fn double_click_connects() {
        let mut app = app();
        app.rows_area = Rect::new(0, 5, 40, 10);
        let click = |row| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 3,
            row,
            modifiers: KeyModifiers::NONE,
        };
        app.on_mouse(click(6));
        assert_eq!(app.table.selected(), Some(1));
        assert_eq!(app.outcome, None);
        app.on_mouse(click(6));
        assert!(
            matches!(&app.request, Some(Request::OpenSession(h, SessionKind::Ssh)) if h.id == 2)
        );
        // Clicking outside the rows does nothing.
        app.on_mouse(click(14));
        assert_eq!(app.table.selected(), Some(1));
    }
}
