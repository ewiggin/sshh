//! Embedded ssh sessions: the system `ssh` running inside a pseudo terminal,
//! with its output fed into a VT100 emulator that the TUI renders.

use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use anyhow::{Context, Result, anyhow};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use ratatui::crossterm::event::{KeyEvent, MouseEvent};
use vt100::MouseProtocolMode;

mod copy_mode;
mod encode;
mod responder;

use encode::{key_bytes, mouse_bytes};

pub use copy_mode::{CopyAction, CopyMode};
pub use responder::Responder;

/// Lines of scrollback kept per session.
const SCROLLBACK: usize = 5000;

/// The emulated terminal of a session.
pub type Terminal = vt100::Parser<Responder>;
type Writer = Arc<Mutex<Box<dyn Write + Send>>>;

pub struct Session {
    parser: Arc<Mutex<Terminal>>,
    master: Box<dyn MasterPty + Send>,
    writer: Writer,
    child: Box<dyn Child + Send + Sync>,
    size: (u16, u16),
    /// Exit description once the ssh process has finished.
    exit: Option<String>,
    copy: Option<CopyMode>,
}

impl Session {
    /// Starts `program args` in a new pseudo terminal of `rows`x`cols`.
    /// `dirty` is set whenever new output arrives, so the TUI redraws.
    pub fn spawn(
        program: &Path,
        args: &[String],
        rows: u16,
        cols: u16,
        dirty: Arc<AtomicBool>,
    ) -> Result<Self> {
        let (rows, cols) = (rows.max(2), cols.max(2));
        let pair = native_pty_system()
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| anyhow!("{e:#}"))
            .context("opening a pseudo terminal")?;
        let mut cmd = CommandBuilder::new(program);
        cmd.args(args);
        cmd.env("TERM", "xterm-256color");
        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| anyhow!("{e:#}"))
            .with_context(|| format!("running {}", program.display()))?;
        // Only the child needs the slave side; dropping ours lets reads end at exit.
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| anyhow!("{e:#}"))?;
        let writer: Writer = Arc::new(Mutex::new(
            pair.master.take_writer().map_err(|e| anyhow!("{e:#}"))?,
        ));
        let parser = Arc::new(Mutex::new(vt100::Parser::new_with_callbacks(
            rows,
            cols,
            SCROLLBACK,
            Responder::default(),
        )));

        let output = Arc::clone(&parser);
        let replies = Arc::clone(&writer);
        thread::spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let answer = match output.lock() {
                            Ok(mut parser) => {
                                parser.process(&buf[..n]);
                                parser.callbacks_mut().take()
                            }
                            Err(_) => Vec::new(),
                        };
                        // Programs wait for these answers, so send them right away.
                        if !answer.is_empty()
                            && let Ok(mut writer) = replies.lock()
                        {
                            let _ = writer.write_all(&answer).and_then(|()| writer.flush());
                        }
                        dirty.store(true, Ordering::Release);
                    }
                }
            }
            dirty.store(true, Ordering::Release);
        });

        Ok(Self {
            parser,
            master: pair.master,
            writer,
            child,
            size: (rows, cols),
            exit: None,
            copy: None,
        })
    }

    pub fn parser(&self) -> MutexGuard<'_, Terminal> {
        // A poisoned lock only means the reader thread panicked mid-update;
        // the screen is still usable.
        self.parser.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn exit(&self) -> Option<&str> {
        self.exit.as_deref()
    }

    /// Checks whether ssh has finished. Returns true if it just did.
    pub fn poll_exit(&mut self) -> bool {
        if self.exit.is_some() {
            return false;
        }
        match self.child.try_wait() {
            Ok(Some(status)) => {
                self.exit = Some(if status.success() {
                    "session ended".into()
                } else {
                    format!("session ended with code {}", status.exit_code())
                });
                true
            }
            Ok(None) => false,
            Err(e) => {
                self.exit = Some(format!("session lost: {e}"));
                true
            }
        }
    }

    pub fn write(&mut self, bytes: &[u8]) {
        if self.exit.is_none() {
            // A failed write means ssh is gone; poll_exit will report it.
            let mut writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            let _ = writer.write_all(bytes).and_then(|()| writer.flush());
        }
    }

    pub fn send_key(&mut self, key: KeyEvent) {
        let app_cursor = self.parser().screen().application_cursor();
        if let Some(bytes) = key_bytes(key, app_cursor) {
            self.parser().screen_mut().set_scrollback(0);
            self.write(&bytes);
        }
    }

    /// Whether the program in the session asked for mouse events.
    pub fn wants_mouse(&self) -> bool {
        self.parser().screen().mouse_protocol_mode() != MouseProtocolMode::None
    }

    /// Sends a mouse event, with `column`/`row` relative to the session screen.
    pub fn send_mouse(&mut self, event: MouseEvent) {
        let (mode, encoding) = {
            let parser = self.parser();
            let screen = parser.screen();
            (
                screen.mouse_protocol_mode(),
                screen.mouse_protocol_encoding(),
            )
        };
        if let Some(bytes) = mouse_bytes(event, mode, encoding) {
            self.write(&bytes);
        }
    }

    pub fn paste(&mut self, text: &str) {
        let bracketed = self.parser().screen().bracketed_paste();
        let mut bytes = Vec::with_capacity(text.len() + 12);
        if bracketed {
            bytes.extend_from_slice(b"\x1b[200~");
        }
        bytes.extend_from_slice(text.replace("\r\n", "\r").replace('\n', "\r").as_bytes());
        if bracketed {
            bytes.extend_from_slice(b"\x1b[201~");
        }
        self.write(&bytes);
    }

    /// Text of the screen as shown (scrolled back or not) from cell `start`
    /// to `end` (row, column), both included. Wrapped lines are joined and
    /// trailing spaces dropped.
    pub fn text_between(&self, start: (u16, u16), end: (u16, u16)) -> String {
        let parser = self.parser();
        let screen = parser.screen();
        let cols = screen.size().1;
        let text = screen.contents_between(start.0, start.1, end.0, (end.1 + 1).min(cols));
        text.lines()
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Scrolls the view back (positive) or forward (negative) through history.
    pub fn scroll(&mut self, delta: isize) {
        let mut parser = self.parser();
        let current = parser.screen().scrollback() as isize;
        parser
            .screen_mut()
            .set_scrollback((current + delta).max(0) as usize);
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        let (rows, cols) = (rows.max(2), cols.max(2));
        if self.size == (rows, cols) {
            return;
        }
        self.size = (rows, cols);
        self.parser().screen_mut().set_size(rows, cols);
        let _ = self.master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        });
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.exit.is_none() {
            let _ = self.child.kill();
        }
    }
}

#[cfg(test)]
/// A session that printed `count` numbered lines and is waiting.
fn session_with_lines(count: usize) -> Session {
    let dirty = Arc::new(AtomicBool::new(false));
    let script = format!("for i in $(seq 1 {count}); do echo line$i; done; sleep 30");
    let session =
        Session::spawn(Path::new("/bin/sh"), &["-c".into(), script], 10, 40, dirty).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !session
        .parser()
        .screen()
        .contents()
        .contains(&format!("line{count}"))
    {
        assert!(std::time::Instant::now() < deadline);
        thread::sleep(std::time::Duration::from_millis(20));
    }
    session
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_the_text_between_two_cells() {
        let session = session_with_lines(3);
        // "line1".."line3" on rows 0..2.
        assert_eq!(session.text_between((0, 2), (1, 2)), "ne1\nlin");
        assert_eq!(session.text_between((2, 0), (2, 200)), "line3");
        assert_eq!(session.text_between((1, 0), (1, 0)), "l");
    }

    #[test]
    fn session_runs_a_program() {
        let dirty = Arc::new(AtomicBool::new(false));
        let mut session = Session::spawn(
            Path::new("/bin/sh"),
            &["-c".into(), "read x; echo got:$x".into()],
            10,
            40,
            Arc::clone(&dirty),
        )
        .unwrap();
        session.write(b"hello\r");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !session.parser().screen().contents().contains("got:hello") {
            assert!(
                std::time::Instant::now() < deadline,
                "{}",
                session.parser().screen().contents()
            );
            thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(dirty.load(Ordering::Acquire));
        while !session.poll_exit() {
            assert!(
                std::time::Instant::now() < deadline,
                "the program did not exit"
            );
            thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(session.exit(), Some("session ended"));
        session.resize(20, 80);
        assert_eq!(session.parser().screen().size(), (20, 80));
    }
}
