//! Bytes an xterm-compatible terminal sends for keys and mouse events.

use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use vt100::{MouseProtocolEncoding, MouseProtocolMode};

/// Bytes an xterm-compatible terminal sends for a mouse event, according to
/// the mode and encoding the program enabled. `None` if the mode doesn't report
/// this event (or the position can't be encoded).
pub fn mouse_bytes(
    event: MouseEvent,
    mode: MouseProtocolMode,
    encoding: MouseProtocolEncoding,
) -> Option<Vec<u8>> {
    use MouseEventKind::*;
    let button = |b: MouseButton| match b {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    };
    let (code, release, motion) = match event.kind {
        Down(b) => (button(b), false, false),
        Up(b) => (button(b), true, false),
        Drag(b) => (button(b) + 32, false, true),
        Moved => (3 + 32, false, true),
        ScrollUp => (64, false, false),
        ScrollDown => (65, false, false),
        ScrollLeft => (66, false, false),
        ScrollRight => (67, false, false),
    };
    let reported = match mode {
        MouseProtocolMode::None => false,
        MouseProtocolMode::Press => !release && !motion,
        MouseProtocolMode::PressRelease => !motion,
        MouseProtocolMode::ButtonMotion => !matches!(event.kind, Moved),
        MouseProtocolMode::AnyMotion => true,
    };
    if !reported {
        return None;
    }
    let mut code = code;
    if mode != MouseProtocolMode::Press {
        let m = event.modifiers;
        code += 4 * u16::from(m.contains(KeyModifiers::SHIFT))
            + 8 * u16::from(m.contains(KeyModifiers::ALT))
            + 16 * u16::from(m.contains(KeyModifiers::CONTROL));
    }
    let (x, y) = (event.column + 1, event.row + 1);
    match encoding {
        MouseProtocolEncoding::Sgr => {
            let end = if release { 'm' } else { 'M' };
            Some(format!("\x1b[<{code};{x};{y}{end}").into_bytes())
        }
        // Without SGR, a release doesn't say which button (3 = "released").
        MouseProtocolEncoding::Default | MouseProtocolEncoding::Utf8 => {
            let code = if release { 3 + (code & !3) } else { code };
            let mut bytes = b"\x1b[M".to_vec();
            for value in [code, x, y] {
                let value = u32::from(value) + 32;
                if encoding == MouseProtocolEncoding::Default {
                    bytes.push(u8::try_from(value).ok()?);
                } else {
                    let mut buf = [0; 4];
                    bytes
                        .extend_from_slice(char::from_u32(value)?.encode_utf8(&mut buf).as_bytes());
                }
            }
            Some(bytes)
        }
    }
}

/// Bytes an xterm-compatible terminal sends for `key`.
pub fn key_bytes(key: KeyEvent, app_cursor: bool) -> Option<Vec<u8>> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    // xterm modifier parameter: 1 + shift + 2*alt + 4*ctrl
    let modifier = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl);

    let cursor = |letter: char| -> Vec<u8> {
        if modifier > 1 {
            format!("\x1b[1;{modifier}{letter}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{letter}").into_bytes()
        } else {
            format!("\x1b[{letter}").into_bytes()
        }
    };
    let tilde = |n: u8| -> Vec<u8> {
        if modifier > 1 {
            format!("\x1b[{n};{modifier}~").into_bytes()
        } else {
            format!("\x1b[{n}~").into_bytes()
        }
    };
    let with_alt = |mut bytes: Vec<u8>| {
        if alt {
            bytes.insert(0, 0x1b);
        }
        bytes
    };

    let bytes = match key.code {
        KeyCode::Char(c) if ctrl => with_alt(vec![control_byte(c)?]),
        KeyCode::Char(c) => with_alt(c.to_string().into_bytes()),
        KeyCode::Enter => with_alt(vec![b'\r']),
        KeyCode::Tab => vec![b'\t'],
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Backspace => with_alt(vec![if ctrl { 0x08 } else { 0x7f }]),
        KeyCode::Esc => vec![0x1b],
        KeyCode::Up => cursor('A'),
        KeyCode::Down => cursor('B'),
        KeyCode::Right => cursor('C'),
        KeyCode::Left => cursor('D'),
        KeyCode::Home => cursor('H'),
        KeyCode::End => cursor('F'),
        KeyCode::Insert => tilde(2),
        KeyCode::Delete => tilde(3),
        KeyCode::PageUp => tilde(5),
        KeyCode::PageDown => tilde(6),
        KeyCode::F(n @ 1..=4) => format!("\x1bO{}", (b'P' + n - 1) as char).into_bytes(),
        KeyCode::F(n @ 5..=12) => tilde([15, 17, 18, 19, 20, 21, 23, 24][usize::from(n - 5)]),
        _ => return None,
    };
    Some(bytes)
}

/// Control character for Ctrl-`c`.
fn control_byte(c: char) -> Option<u8> {
    match c {
        'a'..='z' => Some(c as u8 - b'a' + 1),
        'A'..='Z' => Some(c as u8 - b'A' + 1),
        '@' | ' ' | '2' => Some(0),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' => Some(0x1e),
        '_' | '/' | '7' => Some(0x1f),
        '?' | '8' => Some(0x7f),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn bytes(code: KeyCode, modifiers: KeyModifiers) -> Vec<u8> {
        key_bytes(key(code, modifiers), false).unwrap()
    }

    #[test]
    fn plain_and_control_keys() {
        let none = KeyModifiers::NONE;
        let ctrl = KeyModifiers::CONTROL;
        assert_eq!(bytes(KeyCode::Char('a'), none), b"a");
        assert_eq!(bytes(KeyCode::Char('é'), none), "é".as_bytes());
        assert_eq!(bytes(KeyCode::Char('c'), ctrl), [3]);
        assert_eq!(bytes(KeyCode::Char('w'), ctrl), [0x17]);
        assert_eq!(bytes(KeyCode::Char('d'), ctrl | KeyModifiers::SHIFT), [4]);
        assert_eq!(bytes(KeyCode::Char('b'), KeyModifiers::ALT), b"\x1bb");
        assert_eq!(bytes(KeyCode::Enter, none), b"\r");
        assert_eq!(bytes(KeyCode::Backspace, none), [0x7f]);
        assert_eq!(bytes(KeyCode::Esc, none), [0x1b]);
        assert_eq!(bytes(KeyCode::BackTab, KeyModifiers::SHIFT), b"\x1b[Z");
    }

    #[test]
    fn cursor_and_function_keys() {
        let none = KeyModifiers::NONE;
        assert_eq!(bytes(KeyCode::Up, none), b"\x1b[A");
        assert_eq!(key_bytes(key(KeyCode::Up, none), true).unwrap(), b"\x1bOA");
        assert_eq!(bytes(KeyCode::Left, KeyModifiers::CONTROL), b"\x1b[1;5D");
        assert_eq!(bytes(KeyCode::Home, none), b"\x1b[H");
        assert_eq!(bytes(KeyCode::Delete, none), b"\x1b[3~");
        assert_eq!(bytes(KeyCode::PageDown, KeyModifiers::SHIFT), b"\x1b[6;2~");
        assert_eq!(bytes(KeyCode::F(1), none), b"\x1bOP");
        assert_eq!(bytes(KeyCode::F(5), none), b"\x1b[15~");
        assert_eq!(bytes(KeyCode::F(12), none), b"\x1b[24~");
    }

    #[test]
    fn mouse_encodings_and_modes() {
        use MouseProtocolEncoding as E;
        use MouseProtocolMode as M;
        let ev = |kind, column, row, modifiers| MouseEvent {
            kind,
            column,
            row,
            modifiers,
        };
        let none = KeyModifiers::NONE;
        let down = ev(MouseEventKind::Down(MouseButton::Left), 4, 9, none);
        let up = ev(MouseEventKind::Up(MouseButton::Left), 4, 9, none);
        let wheel = ev(MouseEventKind::ScrollDown, 0, 0, KeyModifiers::CONTROL);
        let drag = ev(MouseEventKind::Drag(MouseButton::Right), 1, 1, none);
        let moved = ev(MouseEventKind::Moved, 1, 1, none);

        assert_eq!(
            mouse_bytes(down, M::PressRelease, E::Sgr).unwrap(),
            b"\x1b[<0;5;10M"
        );
        assert_eq!(
            mouse_bytes(up, M::PressRelease, E::Sgr).unwrap(),
            b"\x1b[<0;5;10m"
        );
        assert_eq!(
            mouse_bytes(wheel, M::PressRelease, E::Sgr).unwrap(),
            b"\x1b[<81;1;1M"
        );
        assert_eq!(
            mouse_bytes(down, M::PressRelease, E::Default).unwrap(),
            b"\x1b[M %*"
        );
        assert_eq!(
            mouse_bytes(up, M::PressRelease, E::Default).unwrap(),
            b"\x1b[M#%*"
        );
        assert_eq!(
            mouse_bytes(drag, M::ButtonMotion, E::Sgr).unwrap(),
            b"\x1b[<34;2;2M"
        );

        // Modes filter what is reported.
        assert_eq!(mouse_bytes(down, M::None, E::Sgr), None);
        assert_eq!(mouse_bytes(up, M::Press, E::Sgr), None);
        assert_eq!(mouse_bytes(drag, M::PressRelease, E::Sgr), None);
        assert_eq!(mouse_bytes(moved, M::ButtonMotion, E::Sgr), None);
        assert_eq!(
            mouse_bytes(moved, M::AnyMotion, E::Sgr).unwrap(),
            b"\x1b[<35;2;2M"
        );

        // Far positions: not encodable in the default encoding, fine in UTF-8.
        let far = ev(MouseEventKind::Down(MouseButton::Left), 300, 0, none);
        assert_eq!(mouse_bytes(far, M::PressRelease, E::Default), None);
        assert_eq!(
            mouse_bytes(far, M::PressRelease, E::Utf8).unwrap(),
            "\x1b[M \u{14d}!".as_bytes()
        );
    }
}
