use super::*;
use crate::claude::activity::Failure;
use omgui_core::{MemorySink, answer};

#[test]
fn claude_permission_selection_and_native_reports() {
    for (configured, flag, init, later, ceiling) in [
        (None, None, "bypassPermissions", "acceptEdits", None),
        (Some("unknown"), None, "bypassPermissions", "acceptEdits", None),
        (Some("default"), Some("default"), "bypassPermissions", "acceptEdits", Some("default")),
        (Some("bypassPermissions"), Some("bypassPermissions"), "acceptEdits", "bypassPermissions", Some("acceptEdits")),
        (Some("acceptEdits"), Some("acceptEdits"), "default", "acceptEdits", Some("default")),
        (Some("bypassPermissions"), Some("bypassPermissions"), "unknown", "bypassPermissions", None),
        (Some("dontAsk"), Some("dontAsk"), "dontAsk", "bypassPermissions", Some("dontAsk")),
        (Some("auto"), Some("auto"), "auto", "auto", Some("auto")),
        (Some("plan"), Some("plan"), "plan", "default", Some("plan")),
    ] {
        let config = SessionConfig { session_id: "policy".into(), approval_mode: configured.map(str::to_owned), ..Default::default() };
        let sink = Arc::new(MemorySink::new());
        let mut mapper = Mapper::create(sink, &config).unwrap();
        let requested = mapper.requested_permission(&config);
        let args = command_args(&config, &[], &Map::new(), requested);
        assert_eq!(args.windows(2).find(|pair| pair[0] == "--permission-mode").map(|pair| pair[1].as_str()), flag, "{configured:?}");
        mapper.caller.launch(&config, requested);
        mapper.handle(json!({"type":"system","subtype":"init","session_id":"claude","permissionMode":init})).unwrap();
        assert_eq!(mapper.caller.mode(), ceiling, "{configured:?} after {init}");
        mapper.handle(json!({"type":"system","subtype":"status","session_id":"claude","permissionMode":later})).unwrap();
        assert_eq!(mapper.effective_approval_mode().as_deref(), Some(later));
        assert_eq!(mapper.caller.mode(), ceiling, "{configured:?} after {later}");
    }
}

#[test]
fn claude_permission_notices_only_attribute_effective_settings() {
    let disabled = json!({"permissions":{"disableAutoMode":"disable"}});
    for (source, label) in [
        ("policySettings", "Managed Claude settings"),
        ("userSettings", "Your Claude settings"),
        ("projectSettings", "This project's Claude settings"),
        ("localSettings", "Your local project settings"),
    ] {
        let reply = json!({"effective":disabled, "sources":[{"source":source, "settings":disabled}]});
        assert_eq!(policy_source(&reply, "auto"), Some(label));
        assert_eq!(policy_source(&reply, "bypassPermissions"), None);
        let override_kept_auto = json!({"effective":{}, "sources":reply["sources"]});
        assert_eq!(policy_source(&override_kept_auto, "auto"), None);
    }
}

#[test]
fn historical_transcript_requires_one_matching_metadata_file() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    let meta = r#"{"toolUseId":"same"}"#;
    std::fs::create_dir(dir.join("agent-folder.meta.json")).unwrap();
    std::fs::write(dir.join("agent-one.meta.json"), meta).unwrap();
    let transcript = dir.join("agent-one.jsonl");
    std::fs::write(&transcript, "").unwrap();
    assert_eq!(subagent_path(&dir, "historical", Some("same")).unwrap(), transcript);
    std::fs::write(dir.join("agent-two.meta.json"), meta).unwrap();
    assert_eq!(subagent_path(&dir, "historical", Some("same")).unwrap_err().code, Errc::NotFound);
}

#[cfg(unix)]
#[test]
fn transcript_and_metadata_links_are_ineligible() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    let target = dir.join("other");
    std::fs::write(&target, r#"{"toolUseId":"same"}"#).unwrap();
    symlink(&target, dir.join("agent-direct.jsonl")).unwrap();
    symlink(&target, dir.join("agent-history.meta.json")).unwrap();
    std::fs::write(dir.join("agent-history.jsonl"), "").unwrap();
    assert!(subagent_path(&dir, "direct", Some("same")).is_err());
    std::fs::write(dir.join("agent-direct.meta.json"), r#"{"toolUseId":"same"}"#).unwrap();
    assert!(subagent_path(&dir, "missing", Some("same")).is_err());
}

fn setup() -> (SessionConfig, Mapper, Arc<MemorySink>) {
    let config = SessionConfig { session_id: "activity".into(), ..Default::default() };
    let sink = Arc::new(MemorySink::new());
    let mapper = Mapper::create(sink.clone(), &config).unwrap();
    (config, mapper, sink)
}

fn fixture() -> (Arc<Shared>, Arc<MemorySink>) {
    let (config, mapper, sink) = setup();
    (Shared::new(config, mapper, Writer::default()), sink)
}

#[cfg(unix)]
fn live_fixture(child: tokio::process::Command) -> (ClaudeSession, Arc<MemorySink>) {
    let (config, mapper, sink) = setup();
    let (rpc, shared) = StdioRpc::spawn_bound(child, ClaudeControl::default(), |writer| Shared::new(config, mapper, writer)).unwrap();
    (ClaudeSession::new(shared, Arc::new(rpc)), sink)
}

#[test]
fn rewinding_invalidates_removed_apps_and_pending_captures() {
    let (shared, _) = fixture();
    let app = |id| McpApp { result: NodeId(id), server: "weather".into(), tool: "open".into(), server_tools: false,
        uri: "ui://weather".into(), html: String::new(), input: Value::Null, output: Value::Null };
    shared.publish_app(0, app(4));
    shared.publish_app(0, app(12));
    shared.rewind_apps(Some(NodeId(10)));
    shared.publish_app(0, app(13));
    assert_eq!(shared.apps.borrow().iter().map(|a| a.result).collect::<Vec<_>>(), vec![NodeId(4)]);
    shared.rewind_apps(None);
    shared.publish_app(1, app(14));
    assert!(shared.apps.borrow().is_empty());
}

#[test]
fn a_rewind_after_an_unconfirmed_opening_requires_a_retained_native_user() {
    let (shared, sink) = fixture();
    let mut mapper = shared.mapper.locked();
    let [session, missing, first_native, later] = std::array::from_fn(|_| Uuid::new_v4().to_string());
    let prompt = Prompt { text: "fixture".into(), ..Default::default() };
    mapper.handle(json!({"type":"system","subtype":"init","session_id":session})).unwrap();
    mapper.open_turn(&prompt, &missing).unwrap();
    mapper.handle(json!({"type":"result","subtype":"success","session_id":session})).unwrap();
    for id in [&first_native, &later] {
        mapper.open_turn(&prompt, id).unwrap();
        mapper.handle(json!({"type":"result","subtype":"success","user_message_uuid":id})).unwrap();
    }
    let dom = sink.dom();
    let attached = Mapper::attach(Arc::new(MemorySink::from_dom(dom.clone())), &dom).unwrap();
    let adapter = ClaudeAdapter::with_executable("claude");
    for (index, id) in [&missing, &first_native, &later].into_iter().enumerate() {
        let node = dom.iter().find(|n| n.is_user_message() && n.str_attr(attr::ID) == Some(id.as_str())).unwrap();
        let eligible = index == 2;
        assert_eq!(adapter.can_rewind_message(&dom, node.id), eligible);
        for state in [&*mapper, &attached] {
            assert_eq!(state.rewind_target(id, node.id, index).is_some(), eligible);
        }
    }
}

#[test]
fn rejected_opening_write_is_ineligible_for_rewind_and_fork() {
    let (shared, sink) = fixture();
    let mut mapper = shared.mapper.locked();
    let [session, previous, rejected] = std::array::from_fn(|_| Uuid::new_v4().to_string());
    let prompt = Prompt { text: "fixture".into(), ..Default::default() };
    mapper.handle(json!({"type":"system","subtype":"init","session_id":session})).unwrap();
    let previous_turn = mapper.open_turn(&prompt, &previous).unwrap();
    mapper.handle(json!({"type":"result","subtype":"success","user_message_uuid":previous})).unwrap();

    let error = mapper.submit_opening_prompt(&prompt, &rejected, OpeningEvidence::Ordinary, || {
        // This fixture has no RPC writer. While submitting, the retained
        // prefix must still fork at the last confirmed prompt.
        let dom = sink.dom();
        assert!(resume_args(&dom, true, None).unwrap().contains(&format!("--resume-session-at={previous}")));
        shared.write(&json!({"type":"user","uuid":rejected}))
    }).unwrap_err();
    assert_eq!(error.code, Errc::Closed);
    assert_eq!(mapper.state(), SessionState::Closed);

    let dom = sink.dom();
    let user = dom.iter().find(|n| n.is_user_message() && n.str_attr(attr::ID) == Some(rejected.as_str())).unwrap();
    assert_eq!(user.str_attr(attr::STATUS), Some("error"));
    assert!(rewind_checkpoint(&dom).is_none());
    assert!(resume_args(&dom, true, None).unwrap().contains(&format!("--resume-session-at={previous}")));
    let attached = Mapper::attach(Arc::new(MemorySink::from_dom(dom.clone())), &dom).unwrap();
    for state in [&*mapper, &attached] {
        assert_eq!(state.rewind_target(&previous, previous_turn, 0), Some(previous_turn));
        assert_eq!(state.rewind_target(&rejected, user.id, 1), None);
        assert_eq!(state.before_rewind(&rejected), None);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn opening_enqueued_after_child_stdin_closed_never_becomes_a_checkpoint() {
    let native = Uuid::new_v4().to_string();
    let init = json!({"type":"system","subtype":"init","session_id":native}).to_string();
    let mut child = tokio::process::Command::new("sh");
    child.args(["-c", r#"exec 0<&-; echo "$1"; exec sleep 15"#, "fixture", &init]);
    let (session, sink) = live_fixture(child);
    let shared = &session.shared;
    let mut state = shared.state.subscribe();
    tokio::time::timeout(Duration::from_secs(5), async {
        while shared.mapper.locked().native_id() != Some(native.as_str()) { state.changed().await.unwrap(); }
    }).await.unwrap();

    // The child has closed stdin. The first local enqueue still succeeds.
    session.send(Prompt { text: "lost prompt".into(), ..Default::default() }).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while shared.write(&json!({"type":"keep_alive"})).is_ok() { tokio::task::yield_now().await; }
    }).await.expect("the RPC writer observed the broken pipe");
    for closed in [false, true] {
        if closed {
            session.rpc.kill();
            tokio::time::timeout(Duration::from_secs(5), state.wait_for(|s| *s == SessionState::Closed)).await.unwrap().unwrap();
        }
        let dom = sink.dom();
        let user = dom.iter().find(|n| n.is_user_message()).unwrap();
        let uuid = user.str_attr(attr::ID).unwrap();
        assert_eq!(user.text, "lost prompt");
        assert_eq!(user.str_attr(attr::STATUS), Some(if closed { "error" } else { "streaming" }));
        let attached_sink = Arc::new(MemorySink::from_dom(dom.clone()));
        let attached = Mapper::attach(attached_sink.clone(), &dom).unwrap();
        for mapper in [&*shared.mapper.locked(), &attached] {
            assert_eq!(mapper.rewind_target(uuid, user.id, 0), None);
        }
        for prefix in [dom, attached_sink.dom()] {
            assert!(rewind_checkpoint(&prefix).is_none());
            assert!(resume_args(&prefix, true, None).unwrap().iter().all(|arg| !arg.starts_with("--resume-session-at=")));
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn recovered_receipt_and_live_and_reattached_checkpoints_require_the_same_session_evidence() {
    let mut child = tokio::process::Command::new("sh");
    child.args(["-c", "exec cat >/dev/null"]);
    let (session, sink) = live_fixture(child);
    let shared = &session.shared;
    let native = Uuid::new_v4().to_string();
    shared.on_notification("system", json!({"type":"system","subtype":"init","session_id":native})).await;
    for (kind, scoped) in [("result", false), ("command_lifecycle", false), ("command_lifecycle", true)] {
        let mut changes = shared.state.subscribe();
        let dispatch = session.deliver_recovered(RecoveredInput::Prompt(Prompt { text: kind.to_owned(), ..Default::default() }));
        let produce = async {
            changes.wait_for(|state| *state == SessionState::Running).await.unwrap();
            let uuid = shared.delivery.locked().as_ref().unwrap().uuid.clone();
            let mut frame = match kind {
                "result" => json!({"type":kind,"subtype":"success","user_message_uuid":uuid}),
                _ => json!({"type":kind,"state":"started","command_uuid":uuid}),
            };
            if scoped { frame["session_id"] = native.clone().into(); }
            shared.on_notification(kind, frame).await;
            if kind != "result" {
                shared.on_notification("result", json!({"type":"result","subtype":"success"})).await;
            }
            uuid
        };
        let (delivery, uuid) = tokio::join!(dispatch, produce);
        if scoped { delivery.unwrap(); } else { assert!(matches!(delivery, Err(DeliveryError::Uncertain(_)))); }
        let dom = sink.dom();
        let attached = Mapper::attach(Arc::new(MemorySink::from_dom(dom.clone())), &dom).unwrap();
        assert_eq!(shared.mapper.locked().prompt_confirmed(&uuid), scoped);
        assert_eq!(attached.prompt_confirmed(&uuid), scoped);
        assert_eq!(rewind_checkpoint(&dom).map(|(_, cursor)| cursor.to_string()), scoped.then_some(uuid));
    }
    session.rpc.kill();
}

#[cfg(unix)]
#[tokio::test(start_paused = true)]
async fn foreign_only_recovered_frames_wait_for_receipt_deadline_and_cannot_confirm_late() {
    let mut child = tokio::process::Command::new("sh");
    child.args(["-c", "exec cat >/dev/null"]);
    let (session, sink) = live_fixture(child);
    let shared = &session.shared;
    let native = Uuid::new_v4().to_string();
    shared.on_notification("system", json!({"type":"system","subtype":"init","session_id":native})).await;
    let dispatch = session.deliver_recovered(RecoveredInput::Prompt(Prompt { text: "recover".into(), ..Default::default() }));
    tokio::pin!(dispatch);
    assert!(futures::poll!(&mut dispatch).is_pending());
    let uuid = shared.delivery.locked().as_ref().unwrap().uuid.clone();
    let mut replay = json!({"type":"user","session_id":"foreign","uuid":uuid,"isReplay":true,"message":{"role":"user"}});
    shared.on_notification("user", replay.clone()).await;
    shared.on_notification("result", json!({"type":"result","session_id":"foreign","user_message_uuid":uuid})).await;
    shared.on_notification("result", json!({"type":"result","session_id":native,"parent_tool_use_id":"child","user_message_uuid":uuid})).await;
    shared.on_notification("result", json!({"type":"result","session_id":native,"parent_tool_use_id":"child"})).await;
    tokio::time::advance(EXIT_GRACE - Duration::from_millis(1)).await;
    assert!(futures::poll!(&mut dispatch).is_pending());
    assert!(!shared.mapper.locked().prompt_confirmed(&uuid));
    tokio::time::advance(Duration::from_millis(1)).await;
    assert!(matches!(dispatch.await, Err(DeliveryError::Uncertain(_))));
    replay["session_id"] = native.clone().into();
    shared.on_notification("user", replay).await;
    shared.on_notification("result", json!({"type":"result","session_id":native,"subtype":"success","user_message_uuid":uuid})).await;
    assert!(!shared.mapper.locked().prompt_confirmed(&uuid));
    let dom = sink.dom();
    assert!(rewind_checkpoint(&dom).is_none());
    let attached = Mapper::attach(Arc::new(MemorySink::from_dom(dom.clone())), &dom).unwrap();
    assert!(!attached.prompt_confirmed(&uuid));
    session.rpc.kill();
}

#[test]
fn durable_resume_cursor_only_advances_to_a_confirmed_opening() {
    let (shared, sink) = fixture();
    let [session, previous] = std::array::from_fn(|_| Uuid::new_v4().to_string());
    let prompt = Prompt { text: "fixture".into(), ..Default::default() };
    let terminal = |uuid: &str| json!({"type":"result","subtype":"success","session_id":session,"user_message_uuid":uuid});
    let mut initial = shared.mapper.locked();
    initial.handle(json!({"type":"system","subtype":"init","session_id":session})).unwrap();
    initial.open_turn(&prompt, &previous).unwrap();
    initial.handle(terminal(&previous)).unwrap();
    let root = sink.dom().root().unwrap().id;
    DomWriter::new(&*sink).set(root, RESUME_AT_ATTR, previous.as_str()).unwrap();
    let mut mapper = Mapper::attach(sink.clone(), &sink.dom()).unwrap();

    for case in ["uncorrelated", "expired", "acknowledged"] {
        let id = Uuid::new_v4().to_string();
        mapper.submit_opening_prompt(&prompt, &id, OpeningEvidence::Recovered, || Ok(())).unwrap();
        match case {
            "uncorrelated" => { mapper.handle(json!({"type":"result","subtype":"success","session_id":session})).unwrap(); }
            "expired" => {
                mapper.abandon_receipt(&id);
                mapper.handle(terminal(&id)).unwrap();
            }
            _ => { mapper.handle(terminal(&id)).unwrap(); }
        }
        let dom = sink.dom();
        let expected = if case == "acknowledged" { &id } else { &previous };
        assert_eq!(dom.root().unwrap().str_attr(RESUME_AT_ATTR), Some(expected.as_str()));
        let reopened = Arc::new(MemorySink::from_dom(dom.clone()));
        let attached = Mapper::attach(reopened.clone(), &dom).unwrap();
        assert_eq!(attached.prompt_confirmed(&id), case == "acknowledged");
        assert!(resume_args(&reopened.dom(), false, None).unwrap().contains(&format!("--resume-session-at={expected}")));
    }
}

#[test]
fn opening_requires_matching_native_evidence_even_when_the_visible_turn_finishes() {
    let (shared, sink) = fixture();
    let mut mapper = shared.mapper.locked();
    let native = Uuid::new_v4().to_string();
    mapper.handle(json!({"type":"system","subtype":"init","session_id":native})).unwrap();
    let prompt = Prompt { text: "visible".into(), ..Default::default() };
    for evidence in ["uncorrelated", "replay", "result", "lifecycle"] {
        let uuid = Uuid::new_v4().to_string();
        let turn = mapper.open_turn(&prompt, &uuid).unwrap();
        let replay = json!({"type":"user","uuid":uuid,"isReplay":true,"session_id":native,"message":{"role":"user"}});
        for (field, wrong) in [("uuid", "another-command"), ("session_id", "another-session"), ("parent_tool_use_id", "subagent")] {
            let mut unrelated = replay.clone();
            unrelated[field] = wrong.into();
            mapper.handle(unrelated).unwrap();
        }
        assert!(!sink.dom().children(turn).find(|n| n.is_user_message()).is_some_and(confirmed_message));
        match evidence {
            "replay" => { mapper.handle(replay).unwrap(); }
            "result" => { mapper.handle(json!({"type":"result","subtype":"success","user_message_uuids":[uuid]})).unwrap(); }
            "lifecycle" => { mapper.handle(json!({"type":"command_lifecycle","state":"started","command_uuid":uuid})).unwrap(); }
            _ => {}
        }
        if mapper.turn_open() { mapper.handle(json!({"type":"result","subtype":"success"})).unwrap(); }
        let dom = sink.dom();
        let user = dom.children(turn).find(|n| n.is_user_message()).unwrap();
        assert_eq!(user.str_attr(attr::STATUS), Some("done"));
        assert_eq!(rewind_checkpoint(&dom).map(|(_, id)| id.to_string()), (evidence != "uncorrelated").then_some(uuid));
    }
}

#[test]
fn recovered_rename_waits_for_a_queued_steer_between_turns() {
    let (shared, _sink) = fixture();
    let mut mapper = shared.mapper.locked();
    let [native, opening, queued] = std::array::from_fn(|_| Uuid::new_v4().to_string());
    let prompt = Prompt { text: "fixture".into(), ..Default::default() };
    mapper.handle(json!({"type":"system","subtype":"init","session_id":native})).unwrap();
    mapper.open_turn(&prompt, &opening).unwrap();
    mapper.steer(prompt, &queued).unwrap();
    mapper.handle(json!({"type":"result","subtype":"success","user_message_uuid":opening})).unwrap();
    assert!(!mapper.turn_open());
    assert_eq!(mapper.state(), SessionState::Running);
    assert_eq!(mapper.confirmed_destination(), Some(native.as_str()));
    assert_eq!(mapper.bind_recovered_control().unwrap_err().code, Errc::Busy);
}

#[test]
fn interrupt_preserves_result_receipts_in_both_orders_even_when_rejected() {
    for accepted in [true, false] {
        for result_first in [true, false] {
            let (shared, sink) = fixture();
            let mut mapper = shared.mapper.locked();
            let [native, prior, opening, consumed, omitted] = std::array::from_fn(|_| Uuid::new_v4().to_string());
            let prompt = Prompt { text: "fixture".into(), ..Default::default() };
            mapper.handle(json!({"type":"system","subtype":"init","session_id":native})).unwrap();
            mapper.open_turn(&prompt, &prior).unwrap();
            mapper.handle(json!({"type":"result","subtype":"success","user_message_uuid":prior})).unwrap();
            let turn = mapper.open_turn(&prompt, &opening).unwrap();
            mapper.steer(prompt.clone(), &consumed).unwrap();
            mapper.steer(prompt.clone(), &omitted).unwrap();
            assert_eq!(mapper.begin_stop(), Some(turn));
            let result = json!({"type":"result","subtype":"success","user_message_uuids":[opening, consumed]});
            let mut stale = result.clone();
            stale["user_message_uuids"] = json!([prior, opening, omitted]);
            mapper.handle(stale).unwrap();
            assert!(!mapper.prompt_confirmed(&opening));
            assert!(!mapper.prompt_confirmed(&omitted));
            if result_first { mapper.handle(result.clone()).unwrap(); }
            if accepted {
                mapper.acknowledge_stop(turn).unwrap();
            } else {
                assert_eq!(mapper.reject_stop(turn).unwrap(), !result_first);
            }
            if !result_first { mapper.handle(result).unwrap(); }
            assert!(!mapper.turn_open());
            assert_eq!(mapper.has_pending_steers(), !accepted);
            let dom = sink.dom();
            let status = |uuid: &str| dom.children(turn).find(|node| node.str_attr(attr::ID) == Some(uuid)).unwrap().str_attr(attr::STATUS);
            assert_eq!(status(&consumed), Some("done"));
            assert_eq!(status(&omitted), Some(if accepted { "cancelled" } else { "streaming" }));
            assert_eq!(rewind_checkpoint(&dom).unwrap().1.to_string(), consumed);
            let restored = Mapper::attach(Arc::new(MemorySink::from_dom(dom.clone())), &dom).unwrap();
            assert!(restored.prompt_confirmed(&consumed));
            assert!(!restored.prompt_confirmed(&omitted));
        }
    }
}

#[test]
fn queued_turn_owns_its_payload_and_result_before_parent_interrupt_reply() {
    for accepted in [true, false] {
        for result_only in [true, false] {
            let (shared, sink) = fixture();
            let mut mapper = shared.mapper.locked();
            let [native, opening, queued, assistant] = std::array::from_fn(|_| Uuid::new_v4().to_string());
            let prompt = Prompt { text: "fixture".into(), ..Default::default() };
            mapper.handle(json!({"type":"system","subtype":"init","session_id":native})).unwrap();
            let parent = mapper.open_turn(&prompt, &opening).unwrap();
            mapper.steer(prompt.clone(), &queued).unwrap();
            assert_eq!(mapper.begin_stop(), Some(parent));
            let parent_result = json!({"type":"result","subtype":"success","user_message_uuid":opening});
            mapper.handle(parent_result.clone()).unwrap();
            let next_result = json!({"type":"result","subtype":"success","user_message_uuid":queued});
            if result_only {
                mapper.handle(next_result.clone()).unwrap();
            } else {
                mapper.handle(json!({"type":"command_lifecycle","command_uuid":queued,"state":"started"})).unwrap();
                mapper.handle(json!({"type":"assistant","uuid":assistant,"message":{"content":[{"type":"text","text":"Next turn output."}]}})).unwrap();
            }
            mapper.handle(parent_result).unwrap();
            assert!(mapper.stop_pending(parent));
            assert_eq!(mapper.state(), SessionState::Running);
            if accepted {
                mapper.acknowledge_stop(parent).unwrap();
            } else {
                assert!(!mapper.reject_stop(parent).unwrap());
            }
            if !result_only {
                assert_eq!(mapper.state(), SessionState::Running);
                mapper.handle(next_result).unwrap();
            }
            assert_eq!(mapper.state(), SessionState::Idle);
            assert!(!mapper.has_pending_steers());
            let dom = sink.dom();
            let turns: Vec<_> = dom.children_of_kind(dom.root().unwrap().id, ElementKind::Turn).collect();
            assert_eq!(turns.len(), 2);
            assert!(turns.iter().all(|turn| turn.str_attr(attr::STATUS) == Some("done")));
            let next = turns[1].id;
            assert!(dom.children(next).any(|node| node.is_user_message() && node.str_attr(attr::ID) == Some(queued.as_str()) && confirmed_message(node)));
            if !result_only { assert!(dom.descendants(next).any(|node| node.text == "Next turn output.")); }
        }
    }
}

#[test]
fn successor_output_before_interrupt_ack_can_report_its_prompt_in_the_result() {
    let (shared, sink) = fixture();
    let mut mapper = shared.mapper.locked();
    let [native, opening, consumed, omitted, assistant, later] = std::array::from_fn(|_| Uuid::new_v4().to_string());
    let prompt = Prompt { text: "fixture".into(), ..Default::default() };
    mapper.handle(json!({"type":"system","subtype":"init","session_id":native})).unwrap();
    let parent = mapper.open_turn(&prompt, &opening).unwrap();
    mapper.steer(prompt.clone(), &consumed).unwrap();
    mapper.steer(prompt.clone(), &omitted).unwrap();
    assert_eq!(mapper.begin_stop(), Some(parent));
    let result = |id: &str| json!({"type":"result","subtype":"success","user_message_uuid":id});
    mapper.handle(result(&opening)).unwrap();
    mapper.handle(json!({"type":"assistant","uuid":assistant,"message":{"content":[{"type":"text","text":"Successor output."}]}})).unwrap();
    let successor = mapper.turn().unwrap();
    assert_ne!(parent, successor);
    mapper.acknowledge_stop(parent).unwrap();
    mapper.steer(prompt.clone(), &later).unwrap();
    mapper.handle(result(&opening)).unwrap();
    assert_eq!(mapper.turn(), Some(successor));
    mapper.handle(result(&consumed)).unwrap();
    let dom = sink.dom();
    let first = dom.children(successor).next().unwrap();
    assert_eq!(first.str_attr(attr::ID), Some(consumed.as_str()));
    assert!(confirmed_message(first));
    assert!(dom.descendants(successor).any(|node| node.text == "Successor output."));
    assert!(dom.children(parent).any(|node| node.str_attr(attr::ID) == Some(omitted.as_str()) && node.str_attr(attr::STATUS) == Some("cancelled")));
    assert!(mapper.prompt_confirmed(&consumed));
    assert!(!mapper.prompt_confirmed(&omitted));
    assert_eq!(rewind_checkpoint(&dom).unwrap().1.to_string(), assistant);
    assert!(resume_args(&dom, true, None).unwrap().contains(&format!("--resume-session-at={assistant}")));
    assert_eq!(mapper.state(), SessionState::Running);
    mapper.handle(result(&later)).unwrap();
    assert!(mapper.prompt_confirmed(&later));
    assert_eq!(mapper.state(), SessionState::Idle);
}

#[test]
fn only_consumed_steers_are_ordered_native_checkpoints_live_and_after_attach() {
    let sink = Arc::new(MemorySink::new());
    let config = SessionConfig { session_id: "ordered".into(), ..Default::default() };
    let mut mapper = Mapper::create(sink.clone(), &config).unwrap();
    let [session, opening, first, second, assistant, discarded, unconsumed, failed, target] = std::array::from_fn(|_| Uuid::new_v4().to_string());
    let prompt = Prompt { text: "fixture".into(), ..Default::default() };
    mapper.handle(json!({"type":"system","subtype":"init","session_id":session})).unwrap();
    mapper.open_turn(&prompt, &opening).unwrap();
    mapper.handle(json!({"type":"user","isReplay":true,"uuid":opening,"message":{"role":"user","content":"fixture"}})).unwrap();
    mapper.steer(prompt.clone(), &first).unwrap();
    mapper.steer(prompt.clone(), &second).unwrap();
    mapper.handle(json!({"type":"assistant","uuid":assistant,"message":{"content":[{"type":"text","text":"Before steering"}]}})).unwrap();
    // Acknowledgements arrive in a different order from the original submissions.
    for id in [&second, &first] {
        mapper.handle(json!({"type":"command_lifecycle","state":"started","command_uuid":id})).unwrap();
    }
    for id in [&discarded, &unconsumed, &failed] { mapper.steer(prompt.clone(), id).unwrap(); }
    mapper.handle(json!({"type":"command_lifecycle","state":"discarded","command_uuid":discarded})).unwrap();
    mapper.finish_steer(&failed, MessageStatus::Error).unwrap();
    mapper.handle(json!({"type":"result","subtype":"success","user_message_uuids":[first]})).unwrap();
    assert_eq!(mapper.state(), SessionState::Running);

    let prefix = sink.dom();
    let (_, checkpoint) = rewind_checkpoint(&prefix).unwrap();
    assert_eq!(checkpoint.to_string(), first);
    assert!(resume_args(&prefix, true, None).unwrap().contains(&format!("--resume-session-at={first}")));
    mapper.handle(json!({"type":"command_lifecycle","state":"refused","command_uuid":unconsumed})).unwrap();
    let turn = mapper.open_turn(&prompt, &target).unwrap();
    mapper.handle(json!({"type":"result","subtype":"error","user_message_uuid":second})).unwrap();
    assert_eq!(mapper.state(), SessionState::Running);
    mapper.handle(json!({"type":"result","subtype":"success","user_message_uuid":target})).unwrap();
    let dom = sink.dom();
    let reattached = Mapper::attach(Arc::new(MemorySink::from_dom(dom.clone())), &dom).unwrap();
    let adapter = ClaudeAdapter::with_executable("claude");
    for (id, eligible) in [(&opening, true), (&first, false), (&second, false), (&target, true), (&failed, false)] {
        let node = dom.iter().find(|node| node.is_user_message() && node.str_attr(attr::ID) == Some(id.as_str())).unwrap();
        assert_eq!(adapter.can_rewind_message(&dom, node.id), eligible);
    }
    for state in [&mapper, &reattached] {
        assert_eq!(state.before_rewind(&target).as_deref(), Some(first.as_str()));
        assert_eq!(state.rewind_cursor(turn, &first, Some(&assistant)), first);
        for id in [&discarded, &unconsumed, &failed] {
            let node = dom.iter().find(|node| node.str_attr(attr::ID) == Some(id.as_str())).unwrap();
            assert!(state.rewind_target(id, node.id, 1).is_none());
        }
    }
}

#[tokio::test(start_paused = true)]
async fn silent_queue_drain_expires_without_confirming_delivery_or_accepting_late_frames() {
    let (shared, sink) = fixture();
    let prompt = Prompt { text: "fixture".into(), ..Default::default() };
    shared.mapped(|mapper| {
        mapper.open_turn(&prompt, "parent")?;
        mapper.steer(prompt.clone(), "queued")
    }).unwrap();
    shared.on_notification("command_lifecycle", json!({"type":"command_lifecycle","command_uuid":"queued","state":"queued"})).await;
    shared.on_notification("result", json!({"type":"result","subtype":"success","user_message_uuid":"parent"})).await;
    assert_eq!(*shared.state.borrow(), SessionState::Running);
    let deadline = (*shared.deadline.borrow()).unwrap();
    tokio::time::sleep_until(deadline.at).await;
    assert!(shared.expire(deadline));
    shared.on_notification("command_lifecycle", json!({"type":"command_lifecycle","command_uuid":"queued","state":"started"})).await;
    assert_eq!(*shared.state.borrow(), SessionState::Closed);
    let dom = sink.dom();
    let queued = dom.iter().find(|node| node.is_user_message() && node.str_attr(attr::ID) == Some("queued")).unwrap();
    assert_eq!(queued.str_attr(attr::STATUS), Some("error"));
    assert!(!confirmed_message(queued));
}

async fn retry(shared: &Shared) {
    shared.on_notification("system", json!({
        "type": "system", "subtype": "api_retry", "attempt": 1, "maxAttempts": 4, "retryDelayMs": 500
    })).await;
}

#[tokio::test]
async fn native_permission_event_after_reply_takes_precedence() {
    let (shared, sink) = fixture();
    let id = "omgui_1";
    *shared.permission_request.locked() = Some(PermissionRequest { id: id.into(), sent: 0, received: None });
    let response = Ok(json!({ "mode": "plan" }));
    shared.on_response(id, &response).await;
    shared.on_notification("system", json!({ "type": "system", "subtype": "status", "permissionMode": "acceptEdits" })).await;
    let request = shared.permission_request.locked().take().unwrap();
    assert_eq!(request.received, Some(0));
    assert!(!shared.mapped(|mapper| mapper.acknowledge_permission(request.at_reply(), "plan")).unwrap());
    sink.with_dom(|dom| assert_eq!(dom.root().unwrap().str_attr("x-claude-permission-mode"), Some("acceptEdits")));
}

#[tokio::test(start_paused = true)]
async fn claude_deadlines_pause_for_user_decisions_and_exclude_background_frames() {
    let (shared, sink) = fixture();
    shared.mapped(|m| m.open_turn(&Prompt { text: "first".into(), by: "user".into(), ..Default::default() }, "one")).unwrap();
    let original = (*shared.deadline.borrow()).unwrap();
    assert_eq!(original.failure, Failure::Stalled);
    tokio::time::advance(Duration::from_secs(30)).await;
    shared.on_notification("assistant", json!({
        "type": "assistant", "parent_tool_use_id": "background",
        "message": {"content": []}
    })).await;
    assert_eq!(*shared.deadline.borrow(), Some(original));

    shared.on_notification("control_request", json!({
        "type": "control_request", "request_id": "approval",
        "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "fixture"}}
    })).await;
    assert_eq!(*shared.state.borrow(), SessionState::Waiting);
    assert_eq!(*shared.deadline.borrow(), None);
    tokio::time::advance(Duration::from_secs(360)).await;
    assert!(!shared.expire(original));
    let decision = sink.with_dom(|dom| dom.iter().find(|n| n.kind == ElementKind::Decision).unwrap().id);
    shared.mapped(|m| m.answer(decision, Answer {
        values: vec![answer::ALLOW_ONCE.into()], by: "user".into(), ..Default::default()
    })).unwrap();
    let resumed = (*shared.deadline.borrow()).unwrap();
    assert_eq!(resumed.turn, original.turn);
    assert!(resumed.at > original.at);
}

#[tokio::test(start_paused = true)]
async fn claude_retry_reuses_the_active_deadline_and_old_stop_does_not_cancel_a_new_turn() {
    let (shared, sink) = fixture();
    let first = shared.mapped(|m| m.open_turn(&Prompt { text: "first".into(), by: "user".into(), ..Default::default() }, "one")).unwrap();
    retry(&shared).await;
    let retry_deadline = (*shared.deadline.borrow()).unwrap();
    assert_eq!(retry_deadline.failure, Failure::RetryExpired);
    tokio::time::advance(Duration::from_secs(30)).await;
    retry(&shared).await;
    assert_eq!(*shared.deadline.borrow(), Some(retry_deadline));

    assert_eq!(shared.mapped(Mapper::begin_stop), Some(first));
    assert_eq!(*shared.deadline.borrow(), None);
    shared.on_notification("result", json!({"type": "result", "subtype": "success"})).await;
    assert_eq!(*shared.state.borrow(), SessionState::Running);
    assert_eq!(shared.mapped(|m| m.open_turn(&Prompt { text: "early".into(), by: "user".into(), ..Default::default() }, "early")).unwrap_err().code, Errc::Busy);
    shared.mapped(|m| m.acknowledge_stop(first)).unwrap();

    let next = shared.mapped(|m| m.open_turn(&Prompt { text: "second".into(), by: "user".into(), ..Default::default() }, "two")).unwrap();
    assert!(!shared.mapped(|m| m.reject_stop(first)).unwrap());
    assert_eq!(*shared.state.borrow(), SessionState::Running);
    assert!(!shared.expire(retry_deadline));
    retry(&shared).await;
    let current = (*shared.deadline.borrow()).unwrap();
    assert_eq!(current.turn, next);

    tokio::time::advance(Duration::from_secs(120)).await;
    assert!(shared.expire(current));
    assert!(!shared.expire(current));
    shared.on_notification("result", json!({"type": "result", "subtype": "success"})).await;
    assert_eq!(*shared.state.borrow(), SessionState::Closed);
    sink.with_dom(|dom| {
        let first_turn = dom.get(first).unwrap();
        let second_turn = dom.get(next).unwrap();
        assert_eq!(first_turn.str_attr(attr::STATUS), Some("done"));
        assert_eq!(second_turn.str_attr(attr::STATUS), Some("error"));
        assert_eq!(dom.iter().filter(|node| node.text == Failure::RetryExpired.notice()).count(), 1);
    });
}

#[test]
fn claude_mcp_auth_stderr_retains_only_fixed_diagnostics() {
    let control = ClaudeControl::default();
    assert_eq!(control.exit_stderr("pre-auth diagnostic".into()), "pre-auth diagnostic");
    control.request(&json!("omgui_mcp_fixture"), "mcp_oauth_callback_url", json!({}));
    let stderr = "https://example.test/?code=oauth-secret\nError: ENOSPC: /private/file";
    assert_eq!(control.exit_stderr(stderr.into()), "Claude ran out of filesystem space");
    assert_eq!(
        control.exit_stderr("late callback containing oauth-secret".into()),
        "Claude stderr was withheld because this process handled MCP authentication",
    );
}
