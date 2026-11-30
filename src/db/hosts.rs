//! Saved connections: insert, update, import, find, list and pin.

use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::{Db, now, unignore_saved};
use crate::model::{Host, HostData};

const HOST_SELECT: &str = "
SELECT h.id, h.alias, h.hostname, h.user, h.port, h.identity_file, h.proxy_jump, h.tmux_session,
       h.extra_options, h.name, h.description, h.notes, h.created_at, h.updated_at, h.pinned,
       (SELECT MAX(connected_at) FROM history WHERE host_id = h.id) AS last_used,
       (SELECT COUNT(*) FROM history WHERE host_id = h.id) AS use_count
FROM hosts h";

impl Db {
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
            let data = &HostData {
                pinned: data.pinned || existing.data.pinned,
                ..data.clone()
            };
            if same_data(&existing.data, data) {
                report.unchanged.push(data.alias.clone());
                continue;
            }
            match on_conflict {
                OnConflict::Skip => {
                    report.skipped.push((
                        data.alias.clone(),
                        "already exists with different data".into(),
                    ));
                }
                OnConflict::Overwrite => {
                    update_in(&tx, existing.id, data)?;
                    report.updated.push(data.alias.clone());
                }
                OnConflict::Rename => {
                    let alias = free_alias(&tx, &data.alias)?;
                    insert_in(
                        &tx,
                        &HostData {
                            alias: alias.clone(),
                            ..data.clone()
                        },
                    )?;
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
        if self.conn.execute(
            "UPDATE hosts SET pinned = ?2 WHERE id = ?1",
            params![id, pinned],
        )? == 0
        {
            bail!("the connection no longer exists");
        }
        Ok(())
    }

    pub fn delete_by_alias(&self, alias: &str) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM hosts WHERE alias = ?1", [alias])?
            > 0)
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
            .query_row(
                &sql,
                params![hostname, user, port, local_user],
                host_from_row,
            )
            .optional()?;
        host.map(|h| with_tags(&self.conn, h)).transpose()
    }

    /// All connections, most recently used first.
    pub fn list_hosts(&self) -> Result<Vec<Host>> {
        let sql = format!("{HOST_SELECT} ORDER BY last_used DESC NULLS LAST, h.alias");
        let mut stmt = self.conn.prepare(&sql)?;
        let hosts = stmt
            .query_map([], host_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        hosts
            .into_iter()
            .map(|h| with_tags(&self.conn, h))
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

fn set_tags(conn: &Connection, host_id: i64, tags: &[String]) -> Result<()> {
    conn.execute("DELETE FROM host_tags WHERE host_id = ?1", [host_id])?;
    for tag in tags.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
        conn.execute(
            "INSERT INTO tags (name) VALUES (?1) ON CONFLICT(name) DO NOTHING",
            [tag],
        )?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::sample;

    #[test]
    fn insert_and_find() {
        let mut db = Db::open_in_memory().unwrap();
        db.insert_host(&sample("db1")).unwrap();

        let host = db.find_by_alias("db1").unwrap().unwrap();
        assert_eq!(host.data.tags, ["db", "prod"]);
        assert_eq!(host.data.extra_options.len(), 1);
        assert_eq!(host.data.tmux_session.as_deref(), Some("ops"));
        assert_eq!(host.use_count, 0);

        assert!(
            db.find_by_target("10.0.0.1", "root", 22, "me")
                .unwrap()
                .is_some()
        );
        assert!(
            db.find_by_target("10.0.0.1", "other", 22, "me")
                .unwrap()
                .is_none()
        );
        assert!(
            db.find_by_target("10.0.0.1", "root", 2222, "me")
                .unwrap()
                .is_none()
        );
        assert!(db.find_by_alias("nope").unwrap().is_none());
    }

    #[test]
    fn target_without_user_matches_local_user() {
        let mut db = Db::open_in_memory().unwrap();
        db.insert_host(&HostData {
            user: None,
            hostname: "Web.Example.com".into(),
            ..sample("w")
        })
        .unwrap();
        assert!(
            db.find_by_target("web.example.com", "me", 22, "me")
                .unwrap()
                .is_some()
        );
        assert!(
            db.find_by_target("web.example.com", "root", 22, "me")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn update_host() {
        let mut db = Db::open_in_memory().unwrap();
        let a = db.insert_host(&sample("a")).unwrap();
        db.insert_host(&sample("b")).unwrap();

        let data = HostData {
            alias: "a2".into(),
            tags: vec!["x".into()],
            ..sample("")
        };
        db.update_host(a, &data).unwrap();
        let host = db.find_by_alias("a2").unwrap().unwrap();
        assert_eq!((host.id, host.data.tags), (a, vec!["x".to_string()]));

        let err = db
            .update_host(
                a,
                &HostData {
                    alias: "b".into(),
                    ..data.clone()
                },
            )
            .unwrap_err();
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
    fn import_strategies() {
        let mut db = Db::open_in_memory().unwrap();
        db.insert_host(&sample("a")).unwrap();
        let changed = HostData {
            hostname: "otro".into(),
            ..sample("a")
        };
        let mut reordered = sample("a");
        reordered.tags.reverse();
        let invalid = HostData {
            alias: "with space".into(),
            ..sample("")
        };
        let batch = [changed.clone(), sample("b"), invalid];

        let r = db.import_hosts(&batch, OnConflict::Skip, false).unwrap();
        assert_eq!(r.added, ["b"]);
        assert_eq!(r.skipped.len(), 2);

        let r = db
            .import_hosts(&[reordered], OnConflict::Skip, false)
            .unwrap();
        assert_eq!(r.unchanged, ["a"]);

        let r = db
            .import_hosts(std::slice::from_ref(&changed), OnConflict::Rename, false)
            .unwrap();
        assert_eq!(r.renamed, [("a".to_string(), "a-2".to_string())]);

        let r = db
            .import_hosts(&[changed], OnConflict::Overwrite, false)
            .unwrap();
        assert_eq!(r.updated, ["a"]);
        assert_eq!(
            db.find_by_alias("a").unwrap().unwrap().data.hostname,
            "otro"
        );
    }

    #[test]
    fn pinning() {
        let mut db = Db::open_in_memory().unwrap();
        let a = db.insert_host(&sample("a")).unwrap();
        db.insert_host(&HostData {
            pinned: true,
            ..sample("b")
        })
        .unwrap();
        assert!(db.find_by_alias("b").unwrap().unwrap().data.pinned);

        db.set_pinned(a, true).unwrap();
        let host = db.find_by_alias("a").unwrap().unwrap();
        assert!(host.data.pinned);
        // Editing keeps it (the form carries it along).
        db.update_host(
            a,
            &HostData {
                hostname: "x".into(),
                ..host.data.clone()
            },
        )
        .unwrap();
        assert!(db.find_by_alias("a").unwrap().unwrap().data.pinned);
        assert!(db.set_pinned(999, true).is_err());

        // Imports can pin but never unpin: an unpinned copy is unchanged.
        let r = db
            .import_hosts(
                &[HostData {
                    hostname: "x".into(),
                    ..sample("a")
                }],
                OnConflict::Skip,
                false,
            )
            .unwrap();
        assert_eq!(r.unchanged, ["a"]);
        let r = db
            .import_hosts(
                &[HostData {
                    hostname: "y".into(),
                    ..sample("a")
                }],
                OnConflict::Overwrite,
                false,
            )
            .unwrap();
        assert_eq!(r.updated, ["a"]);
        assert!(db.find_by_alias("a").unwrap().unwrap().data.pinned);
        db.insert_host(&sample("c")).unwrap();
        db.import_hosts(
            &[HostData {
                pinned: true,
                ..sample("c")
            }],
            OnConflict::Overwrite,
            false,
        )
        .unwrap();
        assert!(db.find_by_alias("c").unwrap().unwrap().data.pinned);
    }

    #[test]
    fn import_dry_run_rolls_back() {
        let mut db = Db::open_in_memory().unwrap();
        let r = db
            .import_hosts(&[sample("a")], OnConflict::Skip, true)
            .unwrap();
        assert_eq!(r.added, ["a"]);
        assert!(db.list_hosts().unwrap().is_empty());
    }

    #[test]
    fn delete_cascades() {
        let mut db = Db::open_in_memory().unwrap();
        let id = db.insert_host(&sample("a")).unwrap();
        db.record_connection(id, &[]).unwrap();
        assert!(db.delete_by_alias("a").unwrap());
        assert!(!db.delete_by_alias("a").unwrap());
        let n: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM history", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
    }
}
