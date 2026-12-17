use super::*;
use omgui_bus_api::NodeKey;
use omgui_harness::testing::ScriptedAdapter;

#[test]
fn delegated_tool_rules_are_antigravity_only() {
    let mut prompt = "Search the repository".to_owned();
    append_target_tool_rules(&mut prompt, "omp", AccessLevel::Full, None);
    assert_eq!(prompt, "Search the repository");
    for access in [AccessLevel::ReadOnly, AccessLevel::Ask, AccessLevel::Edits] {
        let mut prompt = "Search the repository".to_owned();
        append_target_tool_rules(&mut prompt, "antigravity", access, None);
        assert!(prompt.contains("Antigravity tool rules:"));
        assert!(prompt.contains("`git ls-files`") && prompt.contains("`git grep -n`"));
        assert!(!prompt.contains("Full access command allow list"));
    }
}

#[test]
fn delegated_tool_rules_list_full_access_defaults() {
    let mut prompt = String::new();
    append_target_tool_rules(&mut prompt, "antigravity", AccessLevel::Full, None);
    assert!(prompt.contains("  - \"git ls-files\"\n"));
    assert!(prompt.contains("  - \"cargo test\"\n"));
    assert!(prompt.contains("Commands outside this list wait"));
}

#[test]
fn delegated_tool_rules_use_the_custom_allow_list_instead_of_defaults() {
    let mut prompt = String::new();
    let commands = ["git status".into(), "cargo check".into()];
    append_target_tool_rules(&mut prompt, "antigravity", AccessLevel::Full, Some(&commands));
    let listed: Vec<_> = prompt.lines().filter_map(|line| line.strip_prefix("  - ")).collect();
    assert_eq!(listed, ["\"git status\"", "\"cargo check\""]);

    let mut prompt = String::new();
    append_target_tool_rules(&mut prompt, "antigravity", AccessLevel::Full, Some(&[]));
    assert!(prompt.contains("allow list (normal path and argument checks still apply): none."));
}

#[tokio::test]
async fn explicit_reads_leave_only_unclaimed_results_for_automatic_delivery() {
    let dir = tempfile::tempdir().unwrap();
    let app = crate::Application::open_local(dir.path().into(), NodeKey([1; 32]), "local".into()).unwrap();
    let harness = ScriptedAdapter::new("scripted");
    app.register_adapter(Arc::new(harness.clone()), &[]);
    for id in ["parent", "first", "middle"] {
        app.start("scripted", SessionConfig { session_id: id.into(), cwd: dir.path().into(), ..Default::default() }).await.unwrap();
    }
    let writer = app.library().live("parent").unwrap().writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let args = serde_json::from_value(json!({"task":"read", "harness":"scripted", "mode":"async"})).unwrap();
    app.track_orchestration_send("parent");
    app.with_orchestration(|runtime| {
        let mut launch = |id: &str| {
            let (_, delivery) = record_job(runtime, ParentJournal::Open(writer.clone()), JobRecord {
                id, parent: "parent", graph: false, args: &args, access: AccessLevel::ReadOnly,
                title: id, role: "", call: None, container: root, wait: None,
            }).unwrap();
            let _ = finish(runtime, id, JobStatus::Done, id.to_owned());
            delivery
        };
        let first = launch("first");
        let middle = launch("middle");
        let last = launch("last");
        let _ = wake_result(runtime, "parent", "first", &first);
        let wrong = runtime.state.interop.idle["first"].job;
        runtime.state.interop.idle.get_mut("middle").unwrap().job = wrong;
        assert_eq!(task_status(runtime, "parent", "middle", AccessLevel::ReadOnly).unwrap()["text"], "middle");
        assert_eq!(*middle.locked(), Delivery::Acknowledged);
        let (status, delivery) = observe(runtime, "parent", "last").unwrap();
        let snapshot = status.borrow().clone();
        let stale = Arc::new(Mutex::new(Delivery::Wake));
        acknowledge_result(runtime, "parent", "last", &snapshot, &status, &stale);
        assert_eq!(*last.locked(), Delivery::Wake);
        let pending = &runtime.state.interop.pending["parent"];
        assert!(pending.iter().map(|result| result.id.as_str()).eq(["first", "last"]));
        acknowledge_result(runtime, "parent", "last", &snapshot, &status, &delivery);
        assert_eq!(*last.locked(), Delivery::Acknowledged);
        assert_eq!(*first.locked(), Delivery::Wake);
        let args = serde_json::from_value(json!({"task":"read", "harness":"scripted", "mode":"wait"})).unwrap();
        let (_, receipt) = record_job(runtime, ParentJournal::Open(writer.clone()), JobRecord {
                id: "late", parent: "parent", graph: false, args: &args, access: AccessLevel::ReadOnly,
                title: "late", role: "", call: None, container: root, wait: None,
            }).unwrap();
        let _ = finish(runtime, "late", JobStatus::Done, "late".into());
        let (status, observed) = observe(runtime, "parent", "late").unwrap();
        let _ = wake_result(runtime, "parent", "late", &receipt);
        let snapshot = status.borrow().clone();
        acknowledge_result(runtime, "parent", "late", &snapshot, &status, &observed);
        assert_eq!(*receipt.locked(), Delivery::Acknowledged);
    });
    app.clear_orchestration_send("parent");
    tokio::time::timeout(Duration::from_secs(3), async {
        while harness.seen().prompts.is_empty() { tokio::task::yield_now().await; }
    }).await.unwrap();
    let prompts = harness.seen().prompts;
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("\"id\":\"first\""));
    writer.with_dom(|dom| {
        for id in ["first", "middle", "last", "late"] {
            assert_eq!(task_job(dom, id).unwrap().bool_attr(attr::RESULT_ACKNOWLEDGED), Some(true));
        }
    });
    app.with_orchestration(|runtime| assert!(!runtime.state.interop.pending.contains_key("parent")));
    app.shutdown().await.unwrap();
}
