//! Answers to the queries programs send to their terminal.

/// Answers the queries programs send to their terminal (device attributes,
/// cursor position, modes…), which vt100 leaves to the embedder. Without the
/// answers programs like fish or neovim wait for a timeout before starting.
#[derive(Debug, Default)]
pub struct Responder {
    replies: Vec<u8>,
}

impl Responder {
    /// Replies generated since the last call.
    pub fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.replies)
    }
}

impl vt100::Callbacks for Responder {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        i1: Option<u8>,
        i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        if let Some(reply) = csi_reply(screen, i1, i2, params, c) {
            self.replies.extend_from_slice(reply.as_bytes());
        }
    }
}

/// The answer an xterm-like terminal gives to a CSI query, if it is one.
fn csi_reply(
    screen: &vt100::Screen,
    i1: Option<u8>,
    i2: Option<u8>,
    params: &[&[u16]],
    c: char,
) -> Option<String> {
    let param = |i: usize| params.get(i).and_then(|p| p.first()).copied().unwrap_or(0);
    let (row, col) = screen.cursor_position();
    match (i1, i2, c) {
        // Primary device attributes: a VT220 with ANSI colors.
        (None, None, 'c') if param(0) == 0 => Some("\x1b[?62;22c".into()),
        // Secondary device attributes.
        (Some(b'>'), None, 'c') if param(0) == 0 => Some("\x1b[>1;10;0c".into()),
        // Device status report and cursor position report.
        (None, None, 'n') if param(0) == 5 => Some("\x1b[0n".into()),
        (None, None, 'n') if param(0) == 6 => Some(format!("\x1b[{};{}R", row + 1, col + 1)),
        (Some(b'?'), None, 'n') if param(0) == 6 => Some(format!("\x1b[?{};{}R", row + 1, col + 1)),
        // Size of the text area in characters.
        (None, None, 't') if param(0) == 18 => {
            let (rows, cols) = screen.size();
            Some(format!("\x1b[8;{rows};{cols}t"))
        }
        // Terminal name and version (XTVERSION).
        (Some(b'>'), None, 'q') if param(0) == 0 => {
            Some(format!("\x1bP>|sshh {}\x1b\\", env!("CARGO_PKG_VERSION")))
        }
        // Mode queries (DECRQM): 1 = set, 2 = reset, 0 = not recognized.
        (Some(b'?'), Some(b'$'), 'p') => {
            let mode = param(0);
            let state = |on: bool| if on { 1 } else { 2 };
            let status = match mode {
                1 => state(screen.application_cursor()),
                25 => state(!screen.hide_cursor()),
                47 | 1047 | 1049 => state(screen.alternate_screen()),
                2004 => state(screen.bracketed_paste()),
                _ => 0,
            };
            Some(format!("\x1b[?{mode};{status}$y"))
        }
        (Some(b'$'), None, 'p') => Some(format!("\x1b[{};0$y", param(0))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::thread;

    use super::*;
    use crate::tui::session::Session;

    fn answers(input: &[u8]) -> String {
        let mut parser = vt100::Parser::new_with_callbacks(24, 80, 0, Responder::default());
        parser.process(input);
        String::from_utf8(parser.callbacks_mut().take()).unwrap()
    }

    #[test]
    fn answers_terminal_queries() {
        assert_eq!(answers(b"\x1b[c"), "\x1b[?62;22c");
        assert_eq!(answers(b"\x1b[0c"), "\x1b[?62;22c");
        assert_eq!(answers(b"\x1b[>c"), "\x1b[>1;10;0c");
        assert_eq!(answers(b"\x1b[5n"), "\x1b[0n");
        assert_eq!(answers(b"\x1b[3;7H\x1b[6n"), "\x1b[3;7R");
        assert_eq!(answers(b"abc\x1b[?6n"), "\x1b[?1;4R");
        assert_eq!(answers(b"\x1b[18t"), "\x1b[8;24;80t");
        assert_eq!(
            answers(b"\x1b[>q"),
            format!("\x1bP>|sshh {}\x1b\\", env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(answers(b"\x1b[?2004h\x1b[?2004$p"), "\x1b[?2004;1$y");
        assert_eq!(answers(b"\x1b[?2026$p"), "\x1b[?2026;0$y");
        // Ordinary output and unknown sequences get no answer.
        assert_eq!(answers(b"hello\x1b[31mred\x1b[0m\x1b[?u"), "");
    }

    #[test]
    fn programs_get_their_answers() {
        // bash asks for the cursor position and prints the answer it reads.
        let dirty = Arc::new(AtomicBool::new(false));
        let session = Session::spawn(
            Path::new("bash"),
            &[
                "-c".into(),
                r"printf '\033[6n'; IFS= read -rs -d R pos; echo got:${pos#*[}".into(),
            ],
            10,
            40,
            dirty,
        )
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !session.parser().screen().contents().contains("got:1;1") {
            assert!(
                std::time::Instant::now() < deadline,
                "{}",
                session.parser().screen().contents()
            );
            thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}
