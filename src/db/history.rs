//! History of connections.

use anyhow::Result;
use rusqlite::params;

use super::{Db, now};

impl Db {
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
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        rows.map(|row| {
            let (alias, connected_at, args) = row?;
            Ok(HistoryEntry {
                alias,
                connected_at,
                args: serde_json::from_str(&args)?,
            })
        })
        .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub alias: String,
    pub connected_at: i64,
    pub args: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::sample;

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
    fn history_queries() {
        let mut db = Db::open_in_memory().unwrap();
        let a = db.insert_host(&sample("a")).unwrap();
        let b = db.insert_host(&sample("b")).unwrap();
        db.record_connection(a, &["a".into()]).unwrap();
        db.record_connection(b, &["-v".into(), "b".into()]).unwrap();
        db.record_connection(a, &["a".into(), "uptime".into()])
            .unwrap();

        let all = db.history(None, 10).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].args, ["a", "uptime"]);
        let only_b = db.history(Some(b), 10).unwrap();
        assert_eq!((only_b.len(), only_b[0].alias.as_str()), (1, "b"));
        assert_eq!(db.history(None, 2).unwrap().len(), 2);
    }
}
