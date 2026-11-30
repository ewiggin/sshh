//! Types shared by the TUI state and the main loop: embedded sessions, the
//! requests the loop runs and the external programs.

use ratatui::crossterm::event::{KeyEvent, MouseEvent};

use super::SortOrder;
use crate::db::Layout;
use crate::model::{Host, HostData};

/// Program run in the full terminal, suspending the TUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum External {
    Ssh,
    SshCopyId,
}

/// What runs in an embedded session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionKind {
    Ssh,
    Sftp,
}

impl SessionKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ssh => "ssh",
            Self::Sftp => "sftp",
        }
    }
}

/// An embedded session: a connection and what runs in it. A connection can
/// have an ssh and an sftp session at the same time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionKey {
    pub host: i64,
    pub kind: SessionKind,
}

impl SessionKey {
    pub fn ssh(host: i64) -> Self {
        Self {
            host,
            kind: SessionKind::Ssh,
        }
    }

    pub fn sftp(host: i64) -> Self {
        Self {
            host,
            kind: SessionKind::Sftp,
        }
    }
}

/// Operation the main loop must run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Save {
        id: Option<i64>,
        data: Box<HostData>,
    },
    Delete {
        alias: String,
    },
    Copy(Box<HostData>),
    /// Edit the focused form field with $EDITOR.
    Editor,
    Reload,
    /// Open (or reopen, if it ended) an embedded session of a connection.
    OpenSession(Box<Host>, SessionKind),
    /// Open a session of each of these connections.
    OpenSessions(Vec<(Host, SessionKind)>),
    /// Save a layout, replacing the one with the same name.
    SaveLayout(Layout),
    RenameLayout {
        from: String,
        to: String,
    },
    /// Make a layout the one opened at startup (`None`: no default).
    DefaultLayout(Option<String>),
    DeleteLayout(String),
    /// Close every session of a connection.
    CloseSessions(i64),
    /// Close every session.
    CloseAllSessions,
    /// Input for an embedded session.
    Input(SessionKey, KeyEvent),
    Paste(SessionKey, String),
    /// Scroll a session's history (positive = back).
    Scroll(SessionKey, isize),
    /// Mouse event for a session's program, relative to its screen.
    Mouse(SessionKey, MouseEvent),
    /// Enter history mode (move, search and copy lines) in a session.
    StartHistory(SessionKey),
    /// Key for a session in history mode.
    HistoryKey(SessionKey, KeyEvent),
    /// Copy the text of a session's screen between two cells (row, column),
    /// both included, in reading order.
    CopySelection(SessionKey, (u16, u16), (u16, u16)),
    External {
        program: External,
        host: Box<Host>,
    },
    /// Open the theme picker (the themes are read from disk).
    Themes,
    /// Save the theme in config.toml.
    SaveTheme(String),
    /// Save the list order in config.toml.
    SaveSort(SortOrder),
    /// Pin a connection to the top of the list (or unpin it).
    Pin {
        id: i64,
        pinned: bool,
    },
}

/// A pane of the terminal columns: (column, row inside the column).
pub type Pane = (usize, usize);

/// State of the embedded session of a connection, kept in sync by the main loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    Alive,
    Ended,
}
