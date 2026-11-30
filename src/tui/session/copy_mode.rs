//! History mode (like tmux's copy mode): move through a session's history
//! with the keyboard, search it and copy lines.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::Session;

/// History mode (like tmux's copy mode): move through the session's history
/// with the keyboard, search it and copy lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyMode {
    /// Snapshot of every line (history + screen) when the mode started.
    lines: Vec<String>,
    /// Lines above the screen in that snapshot.
    history: usize,
    /// Highlighted line, as an index into `lines`.
    pub cursor: usize,
    /// Start of the line selection (`v`).
    pub anchor: Option<usize>,
    /// Search being typed after `/`.
    pub prompt: Option<String>,
    query: String,
    pending_g: bool,
    pub message: Option<String>,
}

impl CopyMode {
    pub fn total(&self) -> usize {
        self.lines.len()
    }

    /// Index in `lines` of the first screen row when scrolled back `offset`.
    pub fn top(&self, offset: usize) -> usize {
        self.history.saturating_sub(offset)
    }

    /// Lines highlighted: the selection, or just the cursor line.
    pub fn selected(&self) -> (usize, usize) {
        let anchor = self.anchor.unwrap_or(self.cursor);
        (anchor.min(self.cursor), anchor.max(self.cursor))
    }

    fn selected_text(&self) -> String {
        let (from, to) = self.selected();
        self.lines[from..=to].join("\n")
    }

    /// Next line (older if `backwards`) containing the query, wrapping around.
    fn find(&self, backwards: bool) -> Option<usize> {
        let query = self.query.to_lowercase();
        let n = self.lines.len();
        (1..=n)
            .map(|step| {
                if backwards {
                    (self.cursor + n - step) % n
                } else {
                    (self.cursor + step) % n
                }
            })
            .find(|&i| self.lines[i].to_lowercase().contains(&query))
    }
}

/// What a key did in history mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyAction {
    None,
    Exit,
    Copy(String),
}

impl Session {
    pub fn copy_mode(&self) -> Option<&CopyMode> {
        self.copy.as_ref()
    }

    /// Enters history mode on the last line shown (or the cursor line).
    pub fn start_copy_mode(&mut self) {
        let copy = {
            let mut parser = self.parser();
            let screen = parser.screen_mut();
            let offset = screen.scrollback();
            screen.set_scrollback(usize::MAX);
            let history = screen.scrollback();
            let (rows, cols) = screen.size();
            let rows = usize::from(rows);
            // Read the history a screen at a time, oldest first.
            let mut lines = Vec::with_capacity(history + rows);
            while lines.len() < history + rows {
                let back = history.saturating_sub(lines.len());
                screen.set_scrollback(back);
                let top = history - back;
                let skip = lines.len() - top;
                lines.extend(
                    screen
                        .rows(0, cols)
                        .skip(skip)
                        .map(|l| l.trim_end().to_string()),
                );
            }
            screen.set_scrollback(offset);
            let cursor = if offset == 0 {
                history + usize::from(screen.cursor_position().0)
            } else {
                history - offset + rows - 1
            };
            CopyMode {
                lines,
                history,
                cursor,
                anchor: None,
                prompt: None,
                query: String::new(),
                pending_g: false,
                message: None,
            }
        };
        self.copy = Some(copy);
    }

    fn exit_copy_mode(&mut self) {
        self.copy = None;
        self.parser().screen_mut().set_scrollback(0);
    }

    /// Scrolls so that line `line` of the history mode snapshot is visible.
    fn show_line(&mut self, line: usize) {
        let Some(copy) = &self.copy else { return };
        let history = copy.history;
        let mut parser = self.parser();
        let screen = parser.screen_mut();
        let rows = usize::from(screen.size().0);
        let offset = screen.scrollback();
        let top = history.saturating_sub(offset);
        let offset = if line < top {
            history - line
        } else if line >= top + rows {
            history.saturating_sub(line + 1 - rows)
        } else {
            offset
        };
        screen.set_scrollback(offset.min(history));
    }

    /// Handles a key in history mode.
    pub fn copy_key(&mut self, key: KeyEvent) -> CopyAction {
        let Some(mut copy) = self.copy.take() else {
            return CopyAction::None;
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let rows = usize::from(self.size.0);
        let last = copy.lines.len().saturating_sub(1);
        copy.message = None;
        let pending_g = std::mem::take(&mut copy.pending_g);

        if let Some(prompt) = &mut copy.prompt {
            match key.code {
                KeyCode::Enter => {
                    copy.query = std::mem::take(prompt);
                    copy.prompt = None;
                    match copy.find(true) {
                        Some(line) => copy.cursor = line,
                        None => copy.message = Some(format!("'{}' not found", copy.query)),
                    }
                }
                KeyCode::Esc => copy.prompt = None,
                KeyCode::Backspace => {
                    prompt.pop();
                }
                KeyCode::Char(c) if !ctrl => prompt.push(c),
                _ => {}
            }
        } else {
            let cursor = copy.cursor as isize;
            let (page, half) = (rows as isize, (rows / 2).max(1) as isize);
            let target = match key.code {
                KeyCode::Char('d') if ctrl => Some(cursor + half),
                KeyCode::Char('u') if ctrl => Some(cursor - half),
                KeyCode::Char('f') if ctrl => Some(cursor + page),
                KeyCode::Char('b') if ctrl => Some(cursor - page),
                KeyCode::Char('j') | KeyCode::Down => Some(cursor + 1),
                KeyCode::Char('k') | KeyCode::Up => Some(cursor - 1),
                KeyCode::PageDown => Some(cursor + page),
                KeyCode::PageUp => Some(cursor - page),
                KeyCode::Char('G') | KeyCode::End => Some(last as isize),
                KeyCode::Home => Some(0),
                KeyCode::Char('g') if pending_g => Some(0),
                _ => None,
            };
            if let Some(line) = target {
                copy.cursor = line.clamp(0, last as isize) as usize;
            } else {
                match key.code {
                    KeyCode::Char('q') => {
                        self.exit_copy_mode();
                        return CopyAction::Exit;
                    }
                    KeyCode::Esc if copy.anchor.is_some() => copy.anchor = None,
                    KeyCode::Esc => {
                        self.exit_copy_mode();
                        return CopyAction::Exit;
                    }
                    KeyCode::Char('y') | KeyCode::Enter => {
                        let text = copy.selected_text();
                        self.exit_copy_mode();
                        return CopyAction::Copy(text);
                    }
                    KeyCode::Char('g') => copy.pending_g = true,
                    KeyCode::Char('v' | 'V') => {
                        copy.anchor = if copy.anchor.is_some() {
                            None
                        } else {
                            Some(copy.cursor)
                        };
                    }
                    KeyCode::Char('/') => copy.prompt = Some(String::new()),
                    KeyCode::Char(c @ ('n' | 'N')) if !copy.query.is_empty() => {
                        match copy.find(c == 'n') {
                            Some(line) => copy.cursor = line,
                            None => copy.message = Some(format!("'{}' not found", copy.query)),
                        }
                    }
                    _ => {}
                }
            }
        }
        let cursor = copy.cursor;
        self.copy = Some(copy);
        self.show_line(cursor);
        CopyAction::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::session::session_with_lines;

    fn plain(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn keys(session: &mut Session, text: &str) -> CopyAction {
        let mut action = CopyAction::None;
        for c in text.chars() {
            action = session.copy_key(plain(KeyCode::Char(c)));
        }
        action
    }

    #[test]
    fn history_mode_moves_searches_and_copies() {
        let mut session = session_with_lines(50);
        session.start_copy_mode();
        let copy = session.copy_mode().unwrap();
        // 50 lines + the empty cursor line; the cursor starts on the last one.
        assert_eq!((copy.total(), copy.cursor), (51, 50));

        keys(&mut session, "k");
        let cursor = |s: &Session| s.copy_mode().unwrap().cursor;
        assert_eq!(cursor(&session), 49);
        // "line4" matches line4 and line40..line49: search goes backwards.
        keys(&mut session, "/LINE4");
        session.copy_key(plain(KeyCode::Enter));
        assert_eq!(cursor(&session), 48);
        keys(&mut session, "n");
        assert_eq!(cursor(&session), 47);
        keys(&mut session, "N");
        assert_eq!(cursor(&session), 48);
        // A match above the screen scrolls the view back to it.
        keys(&mut session, "/line7");
        session.copy_key(plain(KeyCode::Enter));
        assert_eq!(cursor(&session), 6);
        let offset = session.parser().screen().scrollback();
        assert_eq!(session.copy_mode().unwrap().top(offset), 6);

        // Select three lines and copy them.
        keys(&mut session, "ggjv");
        let action = keys(&mut session, "jjy");
        assert_eq!(action, CopyAction::Copy("line2\nline3\nline4".into()));
        assert!(session.copy_mode().is_none());
        assert_eq!(session.parser().screen().scrollback(), 0);

        // Unknown searches report it; q leaves.
        session.start_copy_mode();
        keys(&mut session, "/nope");
        session.copy_key(plain(KeyCode::Enter));
        assert_eq!(
            session.copy_mode().unwrap().message.as_deref(),
            Some("'nope' not found")
        );
        assert_eq!(keys(&mut session, "q"), CopyAction::Exit);
    }
}
