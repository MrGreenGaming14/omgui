//! Audit log of every remote action, refused and denied ones included, in the `remote_audit` SQLite table.

use loa_util::LockExt;
use loa_util::error::{Errc, Error, Result};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use serde::Serialize;

loa_util::str_enum! {
    /// What the agent (or, for `Terminal`, the user) asked a host to do.
    pub Action { Read => "read", Write => "write", List => "list", Edit => "edit", Command => "command", Terminal => "terminal" }
}

impl Action {
    /// Whether the action changes the host (writes, edits, commands, terminals).
    pub fn mutates(self) -> bool {
        matches!(self, Action::Write | Action::Edit | Action::Command | Action::Terminal)
    }
}

loa_util::str_enum! {
    /// How an action ended; `Ok` includes a command's non-zero exit.
    pub Outcome { Ok => "ok", Error => "error", Refused => "refused", Denied => "denied", Cancelled => "cancelled", TimedOut => "timed_out" }
}

/// One row; `detail` holds the exit status, error text, refusal reason or byte counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuditRecord {
    pub id: i64,
    pub at: SystemTime,
    pub host: String,
    pub session_id: String,
    pub action: Action,
    pub target: String,
    pub outcome: Outcome,
    pub detail: String,
}

/// The `remote_audit` table of an SQLite database.
pub struct Audit(Mutex<Connection>);

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS remote_audit (
    id INTEGER PRIMARY KEY AUTOINCREMENT, at_ms INTEGER NOT NULL, host TEXT NOT NULL, session_id TEXT NOT NULL,
    action TEXT NOT NULL, target TEXT NOT NULL, outcome TEXT NOT NULL, detail TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS remote_audit_session ON remote_audit (session_id, id);
CREATE INDEX IF NOT EXISTS remote_audit_host ON remote_audit (host, id);";

fn to_ms(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn from_ms(ms: i64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(u64::try_from(ms).unwrap_or(0))
}

fn db(e: rusqlite::Error) -> Error {
    Error::new(Errc::Io, format!("audit log: {e}"))
}

fn column<T: std::str::FromStr<Err = String>>(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<T> {
    let text: String = row.get(index)?;
    text.parse().map_err(|e: String| rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, e.into()))
}

impl Audit {
    /// Opens (and creates) the log in the database at `path`.
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path).map_err(db)?;
        conn.execute_batch(SCHEMA).map_err(db)?;
        Ok(Self(Mutex::new(conn)))
    }

    /// A log kept in memory, for when the database can't be opened.
    pub fn memory() -> Self {
        Self::open(Path::new(":memory:")).expect("an in-memory SQLite database opens")
    }

    pub(crate) fn record(&self, r: &AuditRecord) -> Result<i64> {
        let conn = self.0.locked();
        let sql = "INSERT INTO remote_audit (at_ms, host, session_id, action, target, outcome, detail) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)";
        let row = (to_ms(r.at), &r.host, &r.session_id, r.action.as_str(), &r.target, r.outcome.as_str(), &r.detail);
        conn.prepare_cached(sql).and_then(|mut stmt| stmt.execute(row)).map_err(db)?;
        Ok(conn.last_insert_rowid())
    }

    /// The newest `limit` rows, of `host` only when given, newest first.
    pub fn query(&self, host: Option<&str>, limit: usize) -> Result<Vec<AuditRecord>> {
        let sql = "SELECT id, at_ms, host, session_id, action, target, outcome, detail FROM remote_audit
            WHERE ?1 IS NULL OR host = ?1 ORDER BY id DESC LIMIT ?2";
        let conn = self.0.locked();
        let mut stmt = conn.prepare_cached(sql).map_err(db)?;
        let rows = stmt
            .query_map((host, i64::try_from(limit).unwrap_or(i64::MAX)), |row| {
                Ok(AuditRecord {
                    id: row.get(0)?,
                    at: from_ms(row.get(1)?),
                    host: row.get(2)?,
                    session_id: row.get(3)?,
                    action: column(row, 4)?,
                    target: row.get(5)?,
                    outcome: column(row, 6)?,
                    detail: row.get(7)?,
                })
            })
            .map_err(db)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_round_trip_filter_by_host_and_survive_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.db");
        let row = |id, host: &str, outcome| {
            let (session_id, target, at) = ("s1".into(), "/etc/app.conf".into(), UNIX_EPOCH + Duration::from_millis(1_700_000_000_123));
            AuditRecord { id, at, host: host.into(), session_id, action: Action::Write, target, outcome, detail: "d".into() }
        };
        let rows = [row(1, "db", Outcome::Ok), row(2, "web", Outcome::Refused), row(3, "db", Outcome::Denied)];
        for r in &rows {
            Audit::open(&path).unwrap().record(r).unwrap();
        }
        let audit = Audit::open(&path).unwrap();
        assert_eq!(audit.query(Some("db"), 10).unwrap(), [rows[2].clone(), rows[0].clone()]);
        assert_eq!(audit.query(None, 1).unwrap(), [rows[2].clone()]);
    }
}
