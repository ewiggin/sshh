//! Destinations the wizard must not offer to save again.

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

use super::{Db, now};
use crate::model::{Endpoint, HostData, local_user};

impl Db {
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
        let mut stmt = self.conn.prepare(
            "SELECT user, hostname, port, created_at FROM ignored ORDER BY hostname, user, port",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                Endpoint {
                    user: r.get(0)?,
                    hostname: r.get(1)?,
                    port: r.get(2)?,
                },
                r.get(3)?,
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

/// A saved destination is no longer ignored (the wizard wouldn't show anyway).
pub(super) fn unignore_saved(conn: &Connection, data: &HostData) -> Result<()> {
    let user = data.user.clone().unwrap_or_else(local_user);
    conn.execute(
        "DELETE FROM ignored WHERE user = ?1 AND hostname = ?2 AND port = ?3",
        params![user, data.hostname, data.port.unwrap_or(22)],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::sample;

    #[test]
    fn ignored_destinations() {
        let mut db = Db::open_in_memory().unwrap();
        let target = Endpoint {
            user: "root".into(),
            hostname: "10.0.0.1".into(),
            port: 22,
        };
        assert!(!db.is_ignored(&target).unwrap());
        assert!(db.ignore(&target).unwrap());
        assert!(!db.ignore(&target).unwrap());
        assert!(db.is_ignored(&target).unwrap());
        // The hostname is compared without case; user and port must match.
        assert!(
            db.is_ignored(&Endpoint {
                hostname: "10.0.0.1".into(),
                ..target.clone()
            })
            .unwrap()
        );
        let other_port = Endpoint {
            port: 2222,
            ..target.clone()
        };
        assert!(!db.is_ignored(&other_port).unwrap());
        db.ignore(&other_port).unwrap();
        let listed: Vec<String> = db
            .list_ignored()
            .unwrap()
            .iter()
            .map(|(e, _)| e.to_string())
            .collect();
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
        db.ignore(&Endpoint {
            user: "u".into(),
            hostname: "Web.Example.com".into(),
            port: 22,
        })
        .unwrap();
        assert!(
            db.is_ignored(&Endpoint {
                user: "u".into(),
                hostname: "web.example.com".into(),
                port: 22
            })
            .unwrap()
        );
    }
}
