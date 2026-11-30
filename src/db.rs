//! SQLite storage.

// TODO(refactor): split into a `src/db/` module:
//   db/mod.rs        Db (open/init/default_path), now(), shared row helpers
//   db/migrations.rs MIGRATIONS + migrate
//   db/hosts.rs      host CRUD, find_*, pinning, tags, import_hosts (+ OnConflict/ImportReport)
//   db/ignored.rs    ignore/unignore/is_ignored/list_ignored, unignore_saved
//   db/history.rs    record_connection, history, HistoryEntry
//   db/layouts.rs    Layout, LAST_PANES, save/rename/delete/list/default layouts
// with each module's tests moved next to it.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::model::{Endpoint, Host, HostData, local_user};

/// Migrations in order; `PRAGMA user_version` stores how many have been applied.
const MIGRATIONS: &[&str] = &[r#"
CREATE TABLE hosts (
    id            INTEGER PRIMARY KEY,
    alias         TEXT NOT NULL UNIQUE,
    hostname      TEXT NOT NULL,
    user          TEXT,
    port          INTEGER,
    identity_file TEXT,
    proxy_jump    TEXT,
    extra_options TEXT NOT NULL DEFAULT '[]',
    name          TEXT,
    description   TEXT,
    notes         TEXT,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL
);
CREATE TABLE tags (
    id   INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE
);
CREATE TABLE host_tags (
    host_id INTEGER NOT NULL REFERENCES hosts(id) ON DELETE CASCADE,
    tag_id  INTEGER NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    PRIMARY KEY (host_id, tag_id)
);
CREATE TABLE history (
    id           INTEGER PRIMARY KEY,
    host_id      INTEGER NOT NULL REFERENCES hosts(id) ON DELETE CASCADE,
    connected_at INTEGER NOT NULL,
    args         TEXT NOT NULL
);
CREATE INDEX history_host ON history(host_id, connected_at);
"#, r#"
CREATE TABLE layouts (
    id   INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE
);
CREATE TABLE layout_panes (
    layout_id INTEGER NOT NULL REFERENCES layouts(id) ON DELETE CASCADE,
    col       INTEGER NOT NULL,
    row       INTEGER NOT NULL,
    host_id   INTEGER NOT NULL REFERENCES hosts(id) ON DELETE CASCADE,
    sftp      INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (layout_id, col, row)
);
"#, r#"
ALTER TABLE hosts ADD COLUMN tmux_session TEXT;
"#, r#"
CREATE TABLE ignored (
    user       TEXT NOT NULL,
    hostname   TEXT NOT NULL COLLATE NOCASE,
    port       INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (user, hostname, port)
);
"#, r#"
ALTER TABLE layouts ADD COLUMN is_default INTEGER NOT NULL DEFAULT 0;
"#, r#"
ALTER TABLE hosts ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
"#];

const HOST_SELECT: &str = "
SELECT h.id, h.alias, h.hostname, h.user, h.port, h.identity_file, h.proxy_jump, h.tmux_session,
       h.extra_options, h.name, h.description, h.notes, h.created_at, h.updated_at, h.pinned,
       (SELECT MAX(connected_at) FROM history WHERE host_id = h.id) AS last_used,
       (SELECT COUNT(*) FROM history WHERE host_id = h.id) AS use_count
FROM hosts h";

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

    pub fn insert_host(&mut self, data: &HostData) -> Result<i64> {
        let tx = self.conn.transaction()?;
        let id = insert_in(&tx, data)?;
        tx.commit()?;
        Ok(id)
    }

    pub fn update_host(&mut self, id: i64, data: &HostData) -> Result<()> {
        let tx = self.conn.transaction()?;
        update_in(&tx, id, data)?;
        tx.commit()?;
        Ok(())
    }

    /// Imports several connections in a single transaction. With `dry_run`
    /// everything runs the same but is rolled back at the end.
    pub fn import_hosts(
        &mut self,
        hosts: &[HostData],
        on_conflict: OnConflict,
        dry_run: bool,
    ) -> Result<ImportReport> {
        let tx = self.conn.transaction()?;
        let mut report = ImportReport::default();
        for data in hosts {
            if let Err(e) = data.validate() {
                report.skipped.push((data.alias.clone(), format!("{e:#}")));
                continue;
            }
            let Some(existing) = find_alias_in(&tx, &data.alias)? else {
                insert_in(&tx, data)?;
                report.added.push(data.alias.clone());
                continue;
            };
            // Imports can pin but never unpin (ssh_config has no pins).
            let data = &HostData { pinned: data.pinned || existing.data.pinned, ..data.clone() };
            if same_data(&existing.data, data) {
                report.unchanged.push(data.alias.clone());
                continue;
            }
            match on_conflict {
                OnConflict::Skip => {
                    report.skipped.push((data.alias.clone(), "already exists with different data".into()));
                }
                OnConflict::Overwrite => {
                    update_in(&tx, existing.id, data)?;
                    report.updated.push(data.alias.clone());
                }
                OnConflict::Rename => {
                    let alias = free_alias(&tx, &data.alias)?;
                    insert_in(&tx, &HostData { alias: alias.clone(), ..data.clone() })?;
                    report.renamed.push((data.alias.clone(), alias));
                }
            }
        }
        if !dry_run {
            tx.commit()?;
        }
        Ok(report)
    }

    /// Pins or unpins a connection (without touching `updated_at`).
    pub fn set_pinned(&self, id: i64, pinned: bool) -> Result<()> {
        if self.conn.execute("UPDATE hosts SET pinned = ?2 WHERE id = ?1", params![id, pinned])? == 0 {
            bail!("the connection no longer exists");
        }
        Ok(())
    }

    pub fn delete_by_alias(&self, alias: &str) -> Result<bool> {
        Ok(self.conn.execute("DELETE FROM hosts WHERE alias = ?1", [alias])? > 0)
    }

    pub fn find_by_alias(&self, alias: &str) -> Result<Option<Host>> {
        find_alias_in(&self.conn, alias)
    }

    /// Finds a saved connection pointing to `user@hostname:port`. Connections
    /// without a user are compared against `local_user` (what ssh would use).
    pub fn find_by_target(
        &self,
        hostname: &str,
        user: &str,
        port: u16,
        local_user: &str,
    ) -> Result<Option<Host>> {
        let sql = format!(
            "{HOST_SELECT}
             WHERE h.hostname = ?1 COLLATE NOCASE AND COALESCE(h.user, ?4) = ?2
               AND COALESCE(h.port, 22) = ?3
             ORDER BY last_used DESC NULLS LAST, h.id LIMIT 1"
        );
        let host = self
            .conn
            .query_row(&sql, params![hostname, user, port, local_user], host_from_row)
            .optional()?;
        host.map(|h| with_tags(&self.conn, h)).transpose()
    }

    /// All connections, most recently used first.
    pub fn list_hosts(&self) -> Result<Vec<Host>> {
        let sql = format!("{HOST_SELECT} ORDER BY last_used DESC NULLS LAST, h.alias");
        let mut stmt = self.conn.prepare(&sql)?;
        let hosts = stmt.query_map([], host_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        hosts.into_iter().map(|h| with_tags(&self.conn, h)).collect()
    }

    /// Never open the wizard for `target` again. Returns false if it already was.
    pub fn ignore(&self, target: &Endpoint) -> Result<bool> {
        let added = self.conn.execute(
            "INSERT OR IGNORE INTO ignored (user, hostname, port, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![target.user, target.hostname, target.port, now()],
        )?;
        Ok(added > 0)
    }

    /// Returns false if `target` wasn't ignored.
    pub fn unignore(&self, target: &Endpoint) -> Result<bool> {
        let removed = self.conn.execute(
            "DELETE FROM ignored WHERE user = ?1 AND hostname = ?2 AND port = ?3",
            params![target.user, target.hostname, target.port],
        )?;
        Ok(removed > 0)
    }

    pub fn is_ignored(&self, target: &Endpoint) -> Result<bool> {
        let found = self
            .conn
            .query_row(
                "SELECT 1 FROM ignored WHERE user = ?1 AND hostname = ?2 AND port = ?3",
                params![target.user, target.hostname, target.port],
                |_| Ok(()),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// Ignored destinations with the date they were ignored, by hostname.
    pub fn list_ignored(&self) -> Result<Vec<(Endpoint, i64)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT user, hostname, port, created_at FROM ignored ORDER BY hostname, user, port")?;
        let rows = stmt.query_map([], |r| {
            Ok((Endpoint { user: r.get(0)?, hostname: r.get(1)?, port: r.get(2)? }, r.get(3)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn record_connection(&self, host_id: i64, args: &[String]) -> Result<()> {
        self.conn.execute(
            "INSERT INTO history (host_id, connected_at, args) VALUES (?1, ?2, ?3)",
            params![host_id, now(), serde_json::to_string(args)?],
        )?;
        Ok(())
    }

    /// Latest connections (of one connection or of all), most recent first.
    pub fn history(&self, host_id: Option<i64>, limit: usize) -> Result<Vec<HistoryEntry>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT h.alias, hi.connected_at, hi.args
             FROM history hi JOIN hosts h ON h.id = hi.host_id
             WHERE ?1 IS NULL OR hi.host_id = ?1
             ORDER BY hi.connected_at DESC, hi.id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![host_id, limit as i64], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?))
        })?;
        rows.map(|row| {
            let (alias, connected_at, args) = row?;
            Ok(HistoryEntry { alias, connected_at, args: serde_json::from_str(&args)? })
        })
        .collect()
    }

    /// Saves a layout, replacing the one with the same name if any. Returns
    /// true if it replaced one.
    pub fn save_layout(&mut self, layout: &Layout) -> Result<bool> {
        let tx = self.conn.transaction()?;
        // Replacing a layout keeps it as the default if it was.
        let was_default: Option<bool> = tx
            .query_row("SELECT is_default FROM layouts WHERE name = ?1", [&layout.name], |r| r.get(0))
            .optional()?;
        let replaced = tx.execute("DELETE FROM layouts WHERE name = ?1", [&layout.name])? > 0;
        tx.execute(
            "INSERT INTO layouts (name, is_default) VALUES (?1, ?2)",
            params![layout.name, was_default.unwrap_or(false)],
        )?;
        let id = tx.last_insert_rowid();
        for (col, panes) in layout.columns.iter().enumerate() {
            for (row, (host, sftp)) in panes.iter().enumerate() {
                tx.execute(
                    "INSERT INTO layout_panes (layout_id, col, row, host_id, sftp) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![id, col as i64, row as i64, host, sftp],
                )?;
            }
        }
        tx.commit()?;
        Ok(replaced)
    }

    /// Renames a layout. Fails if another layout already has the new name.
    pub fn rename_layout(&self, from: &str, to: &str) -> Result<()> {
        let taken: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM layouts WHERE name = ?1 AND name != ?2)",
            [to, from],
            |r| r.get(0),
        )?;
        if taken {
            bail!("a layout named '{to}' already exists");
        }
        if self.conn.execute("UPDATE layouts SET name = ?2 WHERE name = ?1", [from, to])? == 0 {
            bail!("the layout no longer exists");
        }
        Ok(())
    }

    pub fn delete_layout(&self, name: &str) -> Result<bool> {
        Ok(self.conn.execute("DELETE FROM layouts WHERE name = ?1", [name])? > 0)
    }

    /// All layouts by name. Panes of deleted connections are gone, so a
    /// layout can have fewer panes than when it was saved (or none).
    pub fn list_layouts(&self) -> Result<Vec<Layout>> {
        self.layouts_where("name != ''")
    }

    /// Marks `name` as the layout opened at startup (`None`: no default).
    pub fn set_default_layout(&self, name: Option<&str>) -> Result<()> {
        self.conn.execute("UPDATE layouts SET is_default = COALESCE(name = ?1, 0)", [name])?;
        Ok(())
    }

    /// Saves the panes open when the TUI quits (none: forgets them).
    pub fn save_last_panes(&mut self, columns: Vec<Vec<(i64, bool)>>) -> Result<()> {
        if columns.iter().all(Vec::is_empty) {
            self.delete_layout(LAST_PANES)?;
            return Ok(());
        }
        self.save_layout(&Layout { name: LAST_PANES.into(), columns, default: false })?;
        Ok(())
    }

    /// Panes to open when the TUI starts: the default layout, else (with
    /// `restore_panes`) those of the last session. Empty ones (their
    /// connections were deleted) are skipped.
    pub fn startup_layout(&self, restore_panes: bool) -> Result<Option<Layout>> {
        let has_panes = |l: &Layout| l.columns.iter().any(|c| !c.is_empty());
        if let Some(layout) = self.layouts_where("is_default AND name != ''")?.into_iter().find(has_panes) {
            return Ok(Some(layout));
        }
        if restore_panes {
            return Ok(self.layouts_where("name = ''")?.into_iter().find(has_panes));
        }
        Ok(None)
    }

    fn layouts_where(&self, condition: &str) -> Result<Vec<Layout>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT id, name, is_default FROM layouts WHERE {condition} ORDER BY name COLLATE NOCASE"
        ))?;
        let layouts = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, bool>(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut stmt = self
            .conn
            .prepare("SELECT col, host_id, sftp FROM layout_panes WHERE layout_id = ?1 ORDER BY col, row")?;
        layouts
            .into_iter()
            .map(|(id, name, default)| {
                let panes = stmt
                    .query_map([id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, bool>(2)?)))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                let mut columns: Vec<Vec<(i64, bool)>> = Vec::new();
                let mut last = None;
                for (col, host, sftp) in panes {
                    if last != Some(col) {
                        columns.push(Vec::new());
                        last = Some(col);
                    }
                    columns.last_mut().expect("just pushed").push((host, sftp));
                }
                Ok(Layout { name, columns, default })
            })
            .collect()
    }
}

/// What to do when importing a connection whose alias already exists with different data.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum OnConflict {
    /// Don't import it
    #[default]
    Skip,
    /// Replace the existing one
    Overwrite,
    /// Import it under another alias (alias-2, alias-3…)
    Rename,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub added: Vec<String>,
    pub updated: Vec<String>,
    pub unchanged: Vec<String>,
    /// (original alias, new alias)
    pub renamed: Vec<(String, String)>,
    /// (alias, reason)
    pub skipped: Vec<(String, String)>,
}

/// A saved arrangement of panes: columns left to right, each a stack of
/// panes top to bottom (connection id, true if it shows sftp instead of ssh).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub name: String,
    pub columns: Vec<Vec<(i64, bool)>>,
    /// Opened when the TUI starts (at most one layout is).
    pub default: bool,
}

/// Name of the hidden layout with the panes of the last session (a layout
/// name can't be empty, so it never clashes with the user's).
const LAST_PANES: &str = "";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub alias: String,
    pub connected_at: i64,
    pub args: Vec<String>,
}

fn insert_in(conn: &Connection, data: &HostData) -> Result<i64> {
    data.validate()?;
    let now = now();
    let inserted = conn.execute(
        "INSERT INTO hosts (alias, hostname, user, port, identity_file, proxy_jump,
                            extra_options, name, description, notes, created_at, updated_at,
                            tmux_session, pinned)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11, ?12, ?13)",
        params![
            data.alias,
            data.hostname,
            data.user,
            data.port,
            data.identity_file,
            data.proxy_jump,
            serde_json::to_string(&data.extra_options)?,
            data.name,
            data.description,
            data.notes,
            now,
            data.tmux_session,
            data.pinned,
        ],
    );
    check_alias_conflict(inserted, &data.alias)?;
    let id = conn.last_insert_rowid();
    set_tags(conn, id, &data.tags)?;
    unignore_saved(conn, data)?;
    Ok(id)
}

fn update_in(conn: &Connection, id: i64, data: &HostData) -> Result<()> {
    data.validate()?;
    unignore_saved(conn, data)?;
    let updated = conn.execute(
        "UPDATE hosts SET alias = ?2, hostname = ?3, user = ?4, port = ?5, identity_file = ?6,
                          proxy_jump = ?7, extra_options = ?8, name = ?9, description = ?10,
                          notes = ?11, updated_at = ?12, tmux_session = ?13, pinned = ?14
         WHERE id = ?1",
        params![
            id,
            data.alias,
            data.hostname,
            data.user,
            data.port,
            data.identity_file,
            data.proxy_jump,
            serde_json::to_string(&data.extra_options)?,
            data.name,
            data.description,
            data.notes,
            now(),
            data.tmux_session,
            data.pinned,
        ],
    );
    if check_alias_conflict(updated, &data.alias)? == 0 {
        bail!("the connection no longer exists");
    }
    set_tags(conn, id, &data.tags)
}

fn find_alias_in(conn: &Connection, alias: &str) -> Result<Option<Host>> {
    let sql = format!("{HOST_SELECT} WHERE h.alias = ?1");
    let host = conn.query_row(&sql, [alias], host_from_row).optional()?;
    host.map(|h| with_tags(conn, h)).transpose()
}

fn with_tags(conn: &Connection, mut host: Host) -> Result<Host> {
    let mut stmt = conn.prepare_cached(
        "SELECT t.name FROM tags t JOIN host_tags ht ON ht.tag_id = t.id
         WHERE ht.host_id = ?1 ORDER BY t.name",
    )?;
    host.data.tags = stmt
        .query_map([host.id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(host)
}

/// Compares ignoring tag order.
fn same_data(a: &HostData, b: &HostData) -> bool {
    let sorted = |d: &HostData| {
        let mut tags = d.tags.clone();
        tags.sort();
        tags.dedup();
        HostData { tags, ..d.clone() }
    };
    sorted(a) == sorted(b)
}

/// First free `alias-N`.
fn free_alias(conn: &Connection, alias: &str) -> Result<String> {
    for n in 2.. {
        let candidate = format!("{alias}-{n}");
        if find_alias_in(conn, &candidate)?.is_none() {
            return Ok(candidate);
        }
    }
    unreachable!()
}

/// Turns a `UNIQUE(alias)` violation into a readable error.
fn check_alias_conflict(result: rusqlite::Result<usize>, alias: &str) -> Result<usize> {
    if let Err(rusqlite::Error::SqliteFailure(e, _)) = &result
        && e.code == rusqlite::ErrorCode::ConstraintViolation
    {
        bail!("a connection with alias '{alias}' already exists");
    }
    Ok(result?)
}

fn migrate(conn: &mut Connection) -> Result<()> {
    let applied: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let applied = usize::try_from(applied)?;
    if applied > MIGRATIONS.len() {
        bail!("the database was created by a newer version of sshh");
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(applied) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)
            .with_context(|| format!("applying migration {}", i + 1))?;
        tx.pragma_update(None, "user_version", i64::try_from(i + 1)?)?;
        tx.commit()?;
    }
    Ok(())
}

/// A saved destination is no longer ignored (the wizard wouldn't show anyway).
fn unignore_saved(conn: &Connection, data: &HostData) -> Result<()> {
    let user = data.user.clone().unwrap_or_else(local_user);
    conn.execute(
        "DELETE FROM ignored WHERE user = ?1 AND hostname = ?2 AND port = ?3",
        params![user, data.hostname, data.port.unwrap_or(22)],
    )?;
    Ok(())
}

fn set_tags(conn: &Connection, host_id: i64, tags: &[String]) -> Result<()> {
    conn.execute("DELETE FROM host_tags WHERE host_id = ?1", [host_id])?;
    for tag in tags.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
        conn.execute("INSERT INTO tags (name) VALUES (?1) ON CONFLICT(name) DO NOTHING", [tag])?;
        conn.execute(
            "INSERT OR IGNORE INTO host_tags (host_id, tag_id)
             SELECT ?1, id FROM tags WHERE name = ?2",
            params![host_id, tag],
        )?;
    }
    Ok(())
}

fn host_from_row(row: &Row) -> rusqlite::Result<Host> {
    let extra: String = row.get("extra_options")?;
    let extra_options = serde_json::from_str(&extra).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(Host {
        id: row.get("id")?,
        data: HostData {
            alias: row.get("alias")?,
            hostname: row.get("hostname")?,
            user: row.get("user")?,
            port: row.get("port")?,
            identity_file: row.get("identity_file")?,
            proxy_jump: row.get("proxy_jump")?,
            tmux_session: row.get("tmux_session")?,
            extra_options,
            name: row.get("name")?,
            description: row.get("description")?,
            notes: row.get("notes")?,
            tags: Vec::new(),
            pinned: row.get("pinned")?,
        },
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
        last_used: row.get("last_used")?,
        use_count: row.get("use_count")?,
    })
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SshOption;

    fn sample(alias: &str) -> HostData {
        HostData {
            alias: alias.into(),
            hostname: "10.0.0.1".into(),
            user: Some("root".into()),
            tmux_session: Some("ops".into()),
            extra_options: vec![SshOption { key: "ForwardAgent".into(), value: "yes".into() }],
            tags: vec!["prod".into(), "db".into()],
            ..Default::default()
        }
    }

    #[test]
    fn ignored_destinations() {
        let mut db = Db::open_in_memory().unwrap();
        let target = Endpoint { user: "root".into(), hostname: "10.0.0.1".into(), port: 22 };
        assert!(!db.is_ignored(&target).unwrap());
        assert!(db.ignore(&target).unwrap());
        assert!(!db.ignore(&target).unwrap());
        assert!(db.is_ignored(&target).unwrap());
        // The hostname is compared without case; user and port must match.
        assert!(db.is_ignored(&Endpoint { hostname: "10.0.0.1".into(), ..target.clone() }).unwrap());
        let other_port = Endpoint { port: 2222, ..target.clone() };
        assert!(!db.is_ignored(&other_port).unwrap());
        db.ignore(&other_port).unwrap();
        let listed: Vec<String> = db.list_ignored().unwrap().iter().map(|(e, _)| e.to_string()).collect();
        assert_eq!(listed, ["root@10.0.0.1:22", "root@10.0.0.1:2222"]);
        // Saving the destination takes it out of the list.
        db.insert_host(&sample("db1")).unwrap();
        assert!(!db.is_ignored(&target).unwrap());
        assert!(db.is_ignored(&other_port).unwrap());
        assert!(db.unignore(&other_port).unwrap());
        assert!(!db.unignore(&other_port).unwrap());
        assert!(db.list_ignored().unwrap().is_empty());
    }

    #[test]
    fn ignored_case_insensitive_hostname() {
        let db = Db::open_in_memory().unwrap();
        db.ignore(&Endpoint { user: "u".into(), hostname: "Web.Example.com".into(), port: 22 }).unwrap();
        assert!(db.is_ignored(&Endpoint { user: "u".into(), hostname: "web.example.com".into(), port: 22 }).unwrap());
    }

    #[test]
    fn insert_and_find() {
        let mut db = Db::open_in_memory().unwrap();
        db.insert_host(&sample("db1")).unwrap();

        let host = db.find_by_alias("db1").unwrap().unwrap();
        assert_eq!(host.data.tags, ["db", "prod"]);
        assert_eq!(host.data.extra_options.len(), 1);
        assert_eq!(host.data.tmux_session.as_deref(), Some("ops"));
        assert_eq!(host.use_count, 0);

        assert!(db.find_by_target("10.0.0.1", "root", 22, "me").unwrap().is_some());
        assert!(db.find_by_target("10.0.0.1", "other", 22, "me").unwrap().is_none());
        assert!(db.find_by_target("10.0.0.1", "root", 2222, "me").unwrap().is_none());
        assert!(db.find_by_alias("nope").unwrap().is_none());
    }

    #[test]
    fn target_without_user_matches_local_user() {
        let mut db = Db::open_in_memory().unwrap();
        db.insert_host(&HostData { user: None, hostname: "Web.Example.com".into(), ..sample("w") })
            .unwrap();
        assert!(db.find_by_target("web.example.com", "me", 22, "me").unwrap().is_some());
        assert!(db.find_by_target("web.example.com", "root", 22, "me").unwrap().is_none());
    }

    #[test]
    fn update_host() {
        let mut db = Db::open_in_memory().unwrap();
        let a = db.insert_host(&sample("a")).unwrap();
        db.insert_host(&sample("b")).unwrap();

        let data = HostData { alias: "a2".into(), tags: vec!["x".into()], ..sample("") };
        db.update_host(a, &data).unwrap();
        let host = db.find_by_alias("a2").unwrap().unwrap();
        assert_eq!((host.id, host.data.tags), (a, vec!["x".to_string()]));

        let err = db.update_host(a, &HostData { alias: "b".into(), ..data.clone() }).unwrap_err();
        assert!(err.to_string().contains("already exists"));
        assert!(db.update_host(999, &data).is_err());
    }

    #[test]
    fn duplicate_alias_is_rejected() {
        let mut db = Db::open_in_memory().unwrap();
        db.insert_host(&sample("a")).unwrap();
        let err = db.insert_host(&sample("a")).unwrap_err();
        assert!(err.to_string().contains("already exists"));
    }

    #[test]
    fn history_orders_list() {
        let mut db = Db::open_in_memory().unwrap();
        let a = db.insert_host(&sample("a")).unwrap();
        db.insert_host(&sample("b")).unwrap();
        db.record_connection(a, &["a".into()]).unwrap();

        let hosts = db.list_hosts().unwrap();
        assert_eq!(hosts[0].data.alias, "a");
        assert_eq!(hosts[0].use_count, 1);
        assert!(hosts[0].last_used.is_some());
        assert!(hosts[1].last_used.is_none());
    }

    #[test]
    fn import_strategies() {
        let mut db = Db::open_in_memory().unwrap();
        db.insert_host(&sample("a")).unwrap();
        let changed = HostData { hostname: "otro".into(), ..sample("a") };
        let mut reordered = sample("a");
        reordered.tags.reverse();
        let invalid = HostData { alias: "with space".into(), ..sample("") };
        let batch = [changed.clone(), sample("b"), invalid];

        let r = db.import_hosts(&batch, OnConflict::Skip, false).unwrap();
        assert_eq!(r.added, ["b"]);
        assert_eq!(r.skipped.len(), 2);

        let r = db.import_hosts(&[reordered], OnConflict::Skip, false).unwrap();
        assert_eq!(r.unchanged, ["a"]);

        let r = db.import_hosts(std::slice::from_ref(&changed), OnConflict::Rename, false).unwrap();
        assert_eq!(r.renamed, [("a".to_string(), "a-2".to_string())]);

        let r = db.import_hosts(&[changed], OnConflict::Overwrite, false).unwrap();
        assert_eq!(r.updated, ["a"]);
        assert_eq!(db.find_by_alias("a").unwrap().unwrap().data.hostname, "otro");
    }

    #[test]
    fn pinning() {
        let mut db = Db::open_in_memory().unwrap();
        let a = db.insert_host(&sample("a")).unwrap();
        db.insert_host(&HostData { pinned: true, ..sample("b") }).unwrap();
        assert!(db.find_by_alias("b").unwrap().unwrap().data.pinned);

        db.set_pinned(a, true).unwrap();
        let host = db.find_by_alias("a").unwrap().unwrap();
        assert!(host.data.pinned);
        // Editing keeps it (the form carries it along).
        db.update_host(a, &HostData { hostname: "x".into(), ..host.data.clone() }).unwrap();
        assert!(db.find_by_alias("a").unwrap().unwrap().data.pinned);
        assert!(db.set_pinned(999, true).is_err());

        // Imports can pin but never unpin: an unpinned copy is unchanged.
        let r = db.import_hosts(&[HostData { hostname: "x".into(), ..sample("a") }], OnConflict::Skip, false).unwrap();
        assert_eq!(r.unchanged, ["a"]);
        let r = db.import_hosts(&[HostData { hostname: "y".into(), ..sample("a") }], OnConflict::Overwrite, false).unwrap();
        assert_eq!(r.updated, ["a"]);
        assert!(db.find_by_alias("a").unwrap().unwrap().data.pinned);
        db.insert_host(&sample("c")).unwrap();
        db.import_hosts(&[HostData { pinned: true, ..sample("c") }], OnConflict::Overwrite, false).unwrap();
        assert!(db.find_by_alias("c").unwrap().unwrap().data.pinned);
    }

    #[test]
    fn import_dry_run_rolls_back() {
        let mut db = Db::open_in_memory().unwrap();
        let r = db.import_hosts(&[sample("a")], OnConflict::Skip, true).unwrap();
        assert_eq!(r.added, ["a"]);
        assert!(db.list_hosts().unwrap().is_empty());
    }

    #[test]
    fn history_queries() {
        let mut db = Db::open_in_memory().unwrap();
        let a = db.insert_host(&sample("a")).unwrap();
        let b = db.insert_host(&sample("b")).unwrap();
        db.record_connection(a, &["a".into()]).unwrap();
        db.record_connection(b, &["-v".into(), "b".into()]).unwrap();
        db.record_connection(a, &["a".into(), "uptime".into()]).unwrap();

        let all = db.history(None, 10).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].args, ["a", "uptime"]);
        let only_b = db.history(Some(b), 10).unwrap();
        assert_eq!((only_b.len(), only_b[0].alias.as_str()), (1, "b"));
        assert_eq!(db.history(None, 2).unwrap().len(), 2);
    }

    #[test]
    fn delete_cascades() {
        let mut db = Db::open_in_memory().unwrap();
        let id = db.insert_host(&sample("a")).unwrap();
        db.record_connection(id, &[]).unwrap();
        assert!(db.delete_by_alias("a").unwrap());
        assert!(!db.delete_by_alias("a").unwrap());
        let n: i64 = db.conn.query_row("SELECT COUNT(*) FROM history", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn default_layout_and_last_panes() {
        let mut db = Db::open_in_memory().unwrap();
        let a = db.insert_host(&sample("a")).unwrap();
        let b = db.insert_host(&HostData { alias: "b".into(), hostname: "10.0.0.2".into(), ..Default::default() }).unwrap();
        let layout = |name: &str, host| Layout { name: name.into(), columns: vec![vec![(host, false)]], default: false };
        db.save_layout(&layout("ops", a)).unwrap();
        db.save_layout(&layout("web", b)).unwrap();
        assert_eq!(db.startup_layout(true).unwrap(), None);

        // The last panes: hidden from the list, used only with restore_panes.
        db.save_last_panes(vec![vec![(b, true)]]).unwrap();
        assert_eq!(db.list_layouts().unwrap().len(), 2);
        assert_eq!(db.startup_layout(false).unwrap(), None);
        assert_eq!(db.startup_layout(true).unwrap().unwrap().columns, vec![vec![(b, true)]]);

        // A default layout wins, and there is only one; replacing it keeps it.
        db.set_default_layout(Some("ops")).unwrap();
        db.set_default_layout(Some("web")).unwrap();
        let defaults: Vec<String> =
            db.list_layouts().unwrap().into_iter().filter(|l| l.default).map(|l| l.name).collect();
        assert_eq!(defaults, ["web"]);
        db.save_layout(&layout("web", a)).unwrap();
        let startup = db.startup_layout(false).unwrap().unwrap();
        assert_eq!((startup.name.as_str(), startup.default), ("web", true));
        db.set_default_layout(None).unwrap();
        assert!(db.list_layouts().unwrap().iter().all(|l| !l.default));

        // No panes on quit forgets them; a layout left empty by deleted
        // connections isn't restored.
        db.save_last_panes(Vec::new()).unwrap();
        assert_eq!(db.startup_layout(true).unwrap(), None);
        db.save_last_panes(vec![vec![(b, false)]]).unwrap();
        db.delete_by_alias("b").unwrap();
        assert_eq!(db.startup_layout(true).unwrap(), None);
    }

    #[test]
    fn layouts_are_saved_replaced_and_follow_deleted_hosts() {
        let mut db = Db::open_in_memory().unwrap();
        let (a, b, c) = (
            db.insert_host(&sample("a")).unwrap(),
            db.insert_host(&sample("b")).unwrap(),
            db.insert_host(&sample("c")).unwrap(),
        );
        let layout = Layout { name: "prod".into(), columns: vec![vec![(a, false), (b, true)], vec![(c, false)]], default: false };
        assert!(!db.save_layout(&layout).unwrap());
        db.save_layout(&Layout { name: "Alpha".into(), columns: vec![vec![(a, false)]], default: false }).unwrap();
        assert_eq!(db.list_layouts().unwrap()[1], layout);
        // Same name: replaced.
        let layout = Layout { name: "prod".into(), columns: vec![vec![(a, false)], vec![(c, false)]], default: false };
        assert!(db.save_layout(&layout).unwrap());
        assert_eq!(db.list_layouts().unwrap()[1], layout);
        // A deleted connection leaves its panes; an emptied column disappears.
        db.delete_by_alias("a").unwrap();
        let layouts = db.list_layouts().unwrap();
        assert_eq!(layouts[0].columns, Vec::<Vec<(i64, bool)>>::new());
        assert_eq!(layouts[1].columns, [[(c, false)]]);
        // Renamed, but not over another layout.
        assert!(db.rename_layout("prod", "Alpha").is_err());
        db.rename_layout("prod", "web").unwrap();
        assert_eq!(db.list_layouts().unwrap()[1], Layout { name: "web".into(), columns: vec![vec![(c, false)]], default: false });
        assert!(db.rename_layout("prod", "x").is_err());
        assert!(db.delete_layout("web").unwrap());
        assert!(!db.delete_layout("web").unwrap());
    }

    #[test]
    fn migrations_are_idempotent() {
        let dir = std::env::temp_dir().join(format!("sshh-test-{}", std::process::id()));
        let path = dir.join("t.db");
        Db::open(&path).unwrap();
        Db::open(&path).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }
}
