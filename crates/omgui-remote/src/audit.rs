use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result};
use std::path::Path;
use std::sync::Mutex;

use rusqlite::Connection;
use serde::Serialize;

omgui_util::str_enum! {
    pub Action { Read => "read", Write => "write", List => "list", Edit => "edit", Command => "command", Terminal => "terminal" }
}

impl Action {
    pub fn mutates(self) -> bool {
        matches!(self, Action::Write | Action::Edit | Action::Command | Action::Terminal)
    }
}

omgui_util::str_enum! {
    pub Outcome { Ok => "ok", Error => "error", Refused => "refused", Denied => "denied", Cancelled => "cancelled", TimedOut => "timed_out" }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuditRecord {
    pub id: i64,
    pub at_ms: i64,
    pub host: String,
    pub session_id: String,
    pub action: Action,
    pub target: String,
    pub outcome: Outcome,
    pub detail: String,
}

pub struct Audit(Mutex<Connection>);

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS remote_audit (
    id INTEGER PRIMARY KEY AUTOINCREMENT, at_ms INTEGER NOT NULL, host TEXT NOT NULL, session_id TEXT NOT NULL,
    action TEXT NOT NULL, target TEXT NOT NULL, outcome TEXT NOT NULL, detail TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS remote_audit_session ON remote_audit (session_id, id);
CREATE INDEX IF NOT EXISTS remote_audit_host ON remote_audit (host, id);";

fn db(e: rusqlite::Error) -> Error {
    Error::new(Errc::Io, format!("audit log: {e}"))
}

fn column<T: std::str::FromStr<Err = String>>(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<T> {
    let text: String = row.get(index)?;
    text.parse().map_err(|e: String| rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, e.into()))
}

impl Audit {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path).map_err(db)?;
        conn.execute_batch(SCHEMA).map_err(db)?;
        Ok(Self(Mutex::new(conn)))
    }

    pub fn memory() -> Self {
        Self::open(Path::new(":memory:")).expect("an in-memory SQLite database opens")
    }

    pub(crate) fn record(&self, r: &AuditRecord) -> Result<i64> {
        let conn = self.0.locked();
        let sql = "INSERT INTO remote_audit (at_ms, host, session_id, action, target, outcome, detail) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)";
        let row = (r.at_ms, &r.host, &r.session_id, r.action.as_str(), &r.target, r.outcome.as_str(), &r.detail);
        conn.prepare_cached(sql).and_then(|mut stmt| stmt.execute(row)).map_err(db)?;
        Ok(conn.last_insert_rowid())
    }

    pub fn query(&self, host: Option<&str>, limit: usize) -> Result<Vec<AuditRecord>> {
        let sql = "SELECT id, at_ms, host, session_id, action, target, outcome, detail FROM remote_audit
            WHERE ?1 IS NULL OR host = ?1 ORDER BY id DESC LIMIT ?2";
        let conn = self.0.locked();
        let mut stmt = conn.prepare_cached(sql).map_err(db)?;
        let rows = stmt
            .query_map((host, i64::try_from(limit).unwrap_or(i64::MAX)), |row| {
                Ok(AuditRecord {
                    id: row.get(0)?,
                    at_ms: row.get(1)?,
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
            let (session_id, target) = ("s1".into(), "/etc/app.conf".into());
            AuditRecord { id, at_ms: 1_700_000_000_123, host: host.into(), session_id, action: Action::Write, target, outcome, detail: "d".into() }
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
