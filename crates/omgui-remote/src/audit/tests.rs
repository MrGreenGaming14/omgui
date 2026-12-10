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
