//! SQLite storage.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow};
use rusqlite::Connection;

mod history;
mod hosts;
mod ignored;
mod layouts;
mod migrations;

use ignored::unignore_saved;
use migrations::migrate;

pub use history::HistoryEntry;
pub use hosts::{ImportReport, OnConflict};
pub use layouts::Layout;

pub struct Db {
    conn: Connection,
}

impl Db {
    /// Database path: `$SSHH_DB` or `$XDG_DATA_HOME/sshh/sshh.db` (default `~/.local/share/sshh/sshh.db`).
    pub fn default_path() -> Result<PathBuf> {
        if let Some(path) = std::env::var_os("SSHH_DB") {
            return Ok(path.into());
        }
        // XDG layout on every platform (also on macOS instead of ~/Library/Application
        // Support), so the path is the same everywhere.
        let data = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| directories::BaseDirs::new().map(|d| d.home_dir().join(".local/share")))
            .ok_or_else(|| anyhow!("could not determine the data directory"))?;
        Ok(data.join("sshh").join("sshh.db"))
    }

    pub fn open_default() -> Result<Self> {
        Self::open(&Self::default_path()?)
    }

    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty())
            && !dir.exists()
        {
            fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        Self::init(conn)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(2))?;
        conn.pragma_update(None, "foreign_keys", true)?;
        migrate(&mut conn)?;
        Ok(Self { conn })
    }
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

/// A connection with every field the database stores.
#[cfg(test)]
fn sample(alias: &str) -> crate::model::HostData {
    use crate::model::{HostData, SshOption};

    HostData {
        alias: alias.into(),
        hostname: "10.0.0.1".into(),
        user: Some("root".into()),
        tmux_session: Some("ops".into()),
        extra_options: vec![SshOption {
            key: "ForwardAgent".into(),
            value: "yes".into(),
        }],
        tags: vec!["prod".into(), "db".into()],
        ..Default::default()
    }
}
