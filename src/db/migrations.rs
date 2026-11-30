//! Schema migrations, applied in order; `PRAGMA user_version` stores how many
//! have been. Append new ones, never edit the existing ones.

use anyhow::{Context, Result, bail};
use rusqlite::Connection;

/// Migrations in order; `PRAGMA user_version` stores how many have been applied.
const MIGRATIONS: &[&str] = &[
    r#"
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
"#,
    r#"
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
"#,
    r#"
ALTER TABLE hosts ADD COLUMN tmux_session TEXT;
"#,
    r#"
CREATE TABLE ignored (
    user       TEXT NOT NULL,
    hostname   TEXT NOT NULL COLLATE NOCASE,
    port       INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (user, hostname, port)
);
"#,
    r#"
ALTER TABLE layouts ADD COLUMN is_default INTEGER NOT NULL DEFAULT 0;
"#,
    r#"
ALTER TABLE hosts ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
"#,
];

pub(super) fn migrate(conn: &mut Connection) -> Result<()> {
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

#[cfg(test)]
mod tests {
    use std::fs;

    use crate::db::Db;

    #[test]
    fn migrations_are_idempotent() {
        let dir = std::env::temp_dir().join(format!("sshh-test-{}", std::process::id()));
        let path = dir.join("t.db");
        Db::open(&path).unwrap();
        Db::open(&path).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }
}
