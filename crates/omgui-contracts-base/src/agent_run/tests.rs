use super::*;
use omgui_core::{Draft, ElementKind, NodeId, Value};

fn job(attrs: impl IntoIterator<Item = (&'static str, Value)>) -> Node {
    let mut dom = omgui_core::Dom::new();
    let root = dom.commit(Draft::insert(NodeId::DOCUMENT, ElementKind::Session,
        [(attr::ID, "s".into()), (attr::NODE, "owner".into()), (attr::HARNESS, "omp".into()), (attr::CREATED, Value::Int(1))], ""), 1).unwrap().node;
    let turn = dom.commit(Draft::insert(root, ElementKind::Turn, omgui_core::Attrs::new(), ""), 1).unwrap().node;
    let patch = dom.commit(Draft::insert(turn, ElementKind::Job, attrs, ""), 1).unwrap();
    dom.get(patch.node).unwrap().clone()
}

#[test]
fn encode_is_sparse_compact_and_zero_preserving() {
    assert_eq!(RunDetails::default().encode(), "{}");
    let details = RunDetails { index: Some(0), completion_percent: Some(0), pending: Some(false), ..Default::default() };
    let encoded = details.encode();
    assert!(encoded.contains("\"index\":0"));
    assert!(encoded.contains("\"completionPercent\":0"));
    assert!(encoded.contains("\"pending\":false"));
    // Compacts: only the three reported fields appear.
    assert_eq!(encoded.matches(':').count(), 3);
    assert_eq!(serde_json::from_str::<RunDetails>(&encoded).unwrap(), details);
}

#[test]
fn decode_tolerates_unknown_and_missing_fields() {
    let parsed: RunDetails = serde_json::from_str(r#"{"index":2,"futureField":true}"#).unwrap();
    assert_eq!(parsed.index, Some(2));
    assert_eq!(parsed.activity, None);
    assert_eq!(parsed.retry, None);
}

#[test]
fn from_job_reads_the_host_only_attribute() {
    let details = RunDetails { model_role: Some("engineer".into()), activity: Some(Activity::RunningTool), ..Default::default() };
    let node = job([(attr::KIND, "shell".into()), (attr::RUN_DETAILS, details.encode().into())]);
    assert_eq!(RunDetails::from_job(&node), Some(details));
    let plain = job([(attr::KIND, "shell".into())]);
    assert_eq!(RunDetails::from_job(&plain), None);
    let malformed = job([(attr::KIND, "shell".into()), (attr::RUN_DETAILS, "not-json".into())]);
    assert_eq!(RunDetails::from_job(&malformed), None);
}

#[test]
fn transcript_ref_prefers_native_session_file_then_legacy_session() {
    let legacy = job([(attr::KIND, "subagent".into()), (attr::SESSION, "native/path/run.loaj".into())]);
    assert_eq!(transcript_ref(&legacy), Some("native/path/run.loaj"));
    let native = job([(attr::KIND, "subagent".into()), (native_attr::OMP_SESSION_FILE, "host/only/run.loaj".into()), (attr::SESSION, "legacy-id".into())]);
    assert_eq!(transcript_ref(&native), Some("host/only/run.loaj"));
    let blank = job([(attr::KIND, "subagent".into()), (native_attr::OMP_SESSION_FILE, "  ".into()), (attr::SESSION, "legacy-id".into())]);
    assert_eq!(transcript_ref(&blank), Some("legacy-id"));
    let none = job([(attr::KIND, "subagent".into())]);
    assert_eq!(transcript_ref(&none), None);
}

#[test]
fn merge_applies_only_reported_fields() {
    let mut base = RunDetails { description: Some("d".into()), index: Some(1), pending: Some(true), recent_tools: vec![RunTool { name: "old".into(), ..Default::default() }], result: Some(RunResult { output: Some("partial".into()), ..Default::default() }), ..Default::default() };
    let incoming = RunDetails { description: None, index: Some(2), recent_tools: Vec::new(), recent_output: vec!["line".into()], pending: Some(false), ..Default::default() };
    base.merge(incoming);
    assert_eq!(base.description.as_deref(), Some("d"));
    assert_eq!(base.index, Some(2));
    assert_eq!(base.pending, Some(false));
    // Empty vector is unreported; the old tool list survives.
    assert_eq!(base.recent_tools[0].name, "old");
    assert_eq!(base.recent_output, ["line"]);
}

#[test]
fn merge_replaces_nested_retries_whole_and_merges_result_fieldwise() {
    let mut base = RunDetails {
        retry: Some(RunRetry { attempt: Some(1), max_attempts: Some(3), delay_ms: Some(100), reason: Some("first".into()) }),
        result: Some(RunResult { output: Some("partial".into()), truncated: Some(true), ..Default::default() }),
        ..Default::default()
    };
    let incoming = RunDetails {
        retry: Some(RunRetry { attempt: Some(2), max_attempts: Some(3), delay_ms: Some(200), reason: Some("again".into()) }),
        result: Some(RunResult { error: Some("boom".into()), aborted: Some(true), ..Default::default() }),
        ..Default::default()
    };
    base.merge(incoming);
    assert_eq!(base.retry, Some(RunRetry { attempt: Some(2), max_attempts: Some(3), delay_ms: Some(200), reason: Some("again".into()) }));
    let result = base.result.unwrap();
    assert_eq!(result.output.as_deref(), Some("partial"));
    assert_eq!(result.truncated, Some(true));
    assert_eq!(result.error.as_deref(), Some("boom"));
    assert_eq!(result.aborted, Some(true));
}

#[test]
fn merge_replaces_result_whole_when_baseline_has_none() {
    let mut base = RunDetails::default();
    let incoming = RunDetails { result: Some(RunResult { output: Some("done".into()), isolated: Some(true), ..Default::default() }), ..Default::default() };
    base.merge(incoming);
    let result = base.result.unwrap();
    assert_eq!(result.output.as_deref(), Some("done"));
    assert_eq!(result.isolated, Some(true));
}
