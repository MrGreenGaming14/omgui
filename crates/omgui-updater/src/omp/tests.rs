use super::*;

#[tokio::test]
async fn ready_probe_reads_offered_versions_in_and_out_of_range() {
    let dir = tempfile::tempdir().unwrap();
    for (i, versions) in ["[1,2]", "[3]"].into_iter().enumerate() {
        let (exe, seen) = (dir.path().join(format!("omp{i}")), dir.path().join(format!("args{i}")));
        let ready = format!(r#"{{"type":"ready","protocolVersion":1,"supportedProtocolVersions":{versions}}}"#);
        let body = format!("#!/bin/sh\necho \"$@\" > '{}'\necho '{ready}'\nread ignored\n", seen.display().to_string().replace('\\', "/"));
        omgui_util::exec::write_executable(&exe, body).unwrap();
        let offered = protocol_versions(exe).await.unwrap();
        assert_eq!(serde_json::to_string(&offered).unwrap(), versions);
        assert_eq!(std::fs::read_to_string(&seen).unwrap().trim(), "--mode rpc --no-session");
    }
}

#[test]
fn diff_allows_added_fields_and_reports_changes() {
    let expected = vec![json!({"id": "a", "type": "message", "message": {"content": [{"text": "hi"}]}})];
    let added = vec![json!({"id": "a", "type": "message", "runtime": {}, "message": {"content": [{"text": "hi", "x": 1}]}})];
    assert!(diff_entries(&expected, &added).is_empty());
    let changed = vec![json!({"id": "a", "type": "message", "message": {"content": [{"text": "bye"}]}}), json!({"id": "b", "type": "custom"})];
    assert_eq!(diff_entries(&expected, &changed), ["~ a.message.content[0].text: \"hi\" -> \"bye\"", "+ entry b (custom) unexpected"]);
    assert_eq!(diff_entries(&expected, &[]), ["- entry a (message) missing"]);
}

#[test]
fn bookkeeping_entries_do_not_move_the_content_leaf() {
    let entries = vec![
        json!({"id": "a", "type": "message", "parentId": null}),
        json!({"id": "b", "type": "custom", "customType": "session_activation", "parentId": "a"}),
        json!({"id": "c", "type": "custom", "customType": "session_exit", "parentId": "b"}),
        json!({"id": "d", "type": "custom", "customType": "other", "parentId": "a"}),
    ];
    assert_eq!(content_leaf(&entries, Some("c")), Some("a"));
    assert_eq!(content_leaf(&entries, Some("d")), Some("d"));
    assert_eq!(content_leaf(&entries, Some("zz")), Some("zz"));
    assert!(!is_bookkeeping(&entries[3]));
}
