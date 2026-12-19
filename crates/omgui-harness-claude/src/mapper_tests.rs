use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn handles_arbitrary_frames(
        mut raw in omgui_harness::testing::arbitrary_json(),
        kind in prop::option::of(prop::sample::select(vec![
            "system", "assistant", "user", "result", "rate_limit_event", "command_lifecycle",
            "control_request", "control_cancel_request", "stream_event", "tool_progress",
        ])),
    ) {
        if let (Some(kind), Some(fields)) = (kind, raw.as_object_mut()) {
            fields.insert("type".into(), kind.into());
        }
        let config = SessionConfig { session_id: "session".into(), ..Default::default() };
        let mut mapper = Mapper::create(Arc::new(omgui_core::MemorySink::new()), &config).unwrap();
        mapper.open_turn(&owner_prompt("prompt"), "turn").unwrap();
        let _ = mapper.handle(raw);
    }
}

#[test]
fn removal_warnings_respect_native_reason_metadata() {
    let reason = "Dangerous rmdir operation on system root";
    for kind in ["safetyCheck", "subcommandResults"] {
        assert_eq!(removal_safety_reason(&json!({"decision_reason_type":kind, "classifier_approvable":false, "decision_reason":reason})), Some(reason));
    }
    for frame in [
        json!({"decision_reason_type":"hook", "decision_reason":reason}),
        json!({"decision_reason_type":"rule", "decision_reason":reason}),
        json!({"decision_reason_type":"safetyCheck", "classifier_approvable":true, "decision_reason":reason}),
        json!({"decision_reason_code":"outside_reads_blocked", "decision_reason":reason}),
        json!({"decision_reason":"Rule text mentions Dangerous rm operation on system root"}),
    ] {
        assert_eq!(removal_safety_reason(&frame), None);
    }
}

fn owner_prompt(text: &str) -> Prompt {
    Prompt { text: text.into(), by: "owner".into(), ..Default::default() }
}

#[cfg(unix)]
#[test]
fn live_shell_journals_deltas_between_bounded_compactions() {
    use std::io::Write;
    use omgui_core_api::Op;

    let temp = tempfile::tempdir().unwrap();
    let config = SessionConfig {
        session_id: "shell-journal".into(),
        cwd: temp.path().to_owned(),
        env: [("CLAUDE_CODE_TMPDIR".into(), "logs".into())].into(),
        ..Default::default()
    };
    let directory = temp.path().join("logs").join(format!("claude-{}", unsafe { libc::getuid() })).join("project/s/tasks");
    std::fs::create_dir_all(&directory).unwrap();
    let mut file = std::fs::File::create(directory.join("job.output")).unwrap();
    let limit = task_output::LIMIT;
    file.write_all(&vec![b'x'; limit]).unwrap();
    let root = task_output::Root::discover(&config).unwrap();
    let sink = Arc::new(omgui_core::MemorySink::new());
    let mut mapper = Mapper::create(sink.clone(), &config).unwrap();
    mapper.open_turn(&owner_prompt("shell"), "turn").unwrap();
    mapper.on_task_started("job", &json!({"task_type":"local_bash"})).unwrap();
    let poll_once = |mapper: &mut Mapper| {
        let poll = mapper.shell_tasks(false).pop().unwrap();
        let chunk = root.read("s", "job", false, poll.cursor.as_ref()).unwrap();
        mapper.shell_live_output(poll, chunk).unwrap();
        assert!(mapper.shell_tasks["job"].text.len() <= limit);
    };
    poll_once(&mut mapper);
    let before = sink.patches().len();
    let line = "y".repeat(128);
    for _ in 0..2049 {
        file.write_all(line.as_bytes()).unwrap();
        poll_once(&mut mapper);
    }
    poll_once(&mut mapper);
    let patches = sink.patches();
    let updates = &patches[before..];
    let mut appends = 0;
    let mut replacements = 0;
    let mut bytes = 0;
    for patch in updates {
        match &patch.op {
            Op::Append { text } => {
                assert_eq!(text, &line);
                appends += 1;
                bytes += text.len();
            }
            Op::Set { name, value: Some(V::Str(text)) } if name == omgui_core_api::schema::TEXT => {
                assert_eq!(text.len(), limit / 2);
                replacements += 1;
                bytes += text.len();
            }
            other => panic!("unexpected shell patch {other:?}"),
        }
    }
    assert_eq!((appends, replacements), (2047, 2));
    assert!(bytes <= 2 * 2049 * line.len());
}

#[test]
fn rewinding_a_resumed_agent_restores_the_surviving_execution() {
    for reopen in [false, true] {
        let sink = Arc::new(omgui_core::MemorySink::new());
        let config = SessionConfig { session_id: "agent-rewind".into(), ..Default::default() };
        let mut mapper = Mapper::create(sink.clone(), &config).unwrap();
        let start = |mapper: &mut Mapper, tool: &str, run: &str| {
            mapper.handle(json!({"type":"system","subtype":"task_started","task_type":"local_agent",
                "task_id":"agent","tool_use_id":tool,"run_id":run})).unwrap();
        };
        let terminal = |mapper: &mut Mapper, tool: &str, run: &str, status: &str| {
            mapper.handle(json!({"type":"system","subtype":"task_notification","task_id":"agent",
                "tool_use_id":tool,"run_id":run,"status":status})).unwrap();
        };
        mapper.open_turn(&owner_prompt("first"), "A").unwrap();
        start(&mut mapper, "tool-a", "run-a");
        let first = mapper.jobs["agent"];
        terminal(&mut mapper, "tool-a", "run-a", "completed");
        let summary = |mapper: &mut Mapper, task: &str, tool: &str| {
            mapper.handle(json!({"type":"system","subtype":"task_notification","task_id":task,
                "tool_use_id":tool,"status":"completed","summary":"Finished"})).unwrap();
        };
        summary(&mut mapper, "agent", "tool-a");
        mapper.on_task_started("other", &json!({"task_type":"local_agent","tool_use_id":"tool-other"})).unwrap();
        let other = mapper.jobs["other"];
        summary(&mut mapper, "other", "tool-other");
        mapper.handle(json!({"type":"result","subtype":"success"})).unwrap();
        let removed = mapper.open_turn(&owner_prompt("resume"), "B").unwrap();
        start(&mut mapper, "tool-b", "run-b");
        terminal(&mut mapper, "tool-b", "run-b", "failed");
        mapper.handle(json!({"type":"result","subtype":"success"})).unwrap();

        if reopen { mapper = Mapper::attach(sink.clone(), &sink.dom()).unwrap(); }
        mapper.after_rewind(removed, "earlier".into());
        assert_eq!(mapper.transcript_tool("agent"), Some("tool-a"));
        if !reopen {
            assert_eq!(mapper.jobs["agent"], first);
            assert_eq!(mapper.subagent_status("agent"), Some(JobStatus::Done));
        }
        summary(&mut mapper, "agent", "tool-a");
        summary(&mut mapper, "other", "tool-other");
        assert_eq!(sink.dom().get(first).unwrap().text, "Finished");
        assert_eq!(sink.dom().get(other).unwrap().text, "Finished");
        mapper.open_turn(&owner_prompt("resume again"), "C").unwrap();
        start(&mut mapper, "tool-b", "run-b");
        start(&mut mapper, "tool-c", "run-c");
        let current = mapper.jobs["agent"];
        assert_ne!(current, first);
        assert_eq!(mapper.subagent_tool("agent"), Some("tool-c"));
        terminal(&mut mapper, "tool-b", "run-b", "stopped");
        mapper.handle(json!({"type":"system","subtype":"task_notification","task_id":"agent","status":"failed"})).unwrap();
        assert_eq!(mapper.subagent_status("agent"), Some(JobStatus::Running));
        terminal(&mut mapper, "tool-c", "run-c", "stopped");
        assert_eq!(mapper.subagent_status("agent"), Some(JobStatus::Cancelled));
        let dom = sink.dom();
        assert_eq!(dom.get(current).unwrap().str_attr(attr::STATUS), Some(JobStatus::Cancelled.as_str()));
        assert_eq!(dom.get(first).unwrap().str_attr(attr::STATUS), Some(JobStatus::Done.as_str()));
    }
}

#[test]
fn fork_and_rewind_resumption_treat_the_source_identity_differently() {
    use super::*;
    let sink = Arc::new(omgui_core::MemorySink::new());
    let config = SessionConfig { session_id: "fork-lineage".into(), ..Default::default() };
    Mapper::create(sink.clone(), &config).unwrap();
    let root = sink.dom().root().unwrap().id;
    DomWriter::new(&*sink).set(root, attr::NATIVE_ID, "source").unwrap();
    let source = sink.dom();
    let init = |id, parent| json!({"type":"system", "subtype":"init", "session_id":id, "parent_tool_use_id":parent});
    let mut fork = Mapper::attach(sink.clone(), &source).unwrap().expect_fork_init("source");
    fork.handle(json!({"type":"system","subtype":"init","session_id":"source","permissionMode":"plan"})).unwrap();
    fork.handle(json!({"type":"system","subtype":"status","session_id":"source","permissionMode":"plan"})).unwrap();
    fork.handle(json!({"type":"system","subtype":"session_title_changed","session_id":"source","title":"source title"})).unwrap();
    assert_eq!((fork.title_revision(), fork.permission_revision()), (0, 0));
    assert!(fork.confirmed_destination().is_none());
    assert_eq!(fork.input_session_id(), "default");
    fork.handle(init("nested", json!("subagent"))).unwrap();
    assert_eq!(fork.input_session_id(), "default");
    fork.handle(init("fork", Value::Null)).unwrap();
    fork.handle(init("source", Value::Null)).unwrap();
    assert_eq!(fork.input_session_id(), "fork");
    assert_eq!(sink.dom().root().unwrap().str_attr(attr::NATIVE_ID), Some("fork"));

    let resume_sink = Arc::new(omgui_core::MemorySink::from_dom(source.clone()));
    let mut resumed = Mapper::attach(resume_sink.clone(), &source).unwrap().preserve_native_id();
    resumed.handle(init("different", Value::Null)).unwrap();
    assert_eq!(resumed.state(), SessionState::Closed);
    assert_eq!(resume_sink.dom().root().unwrap().str_attr(attr::NATIVE_ID), Some("source"));
}

#[test]
fn scoped_controls_require_the_confirmed_fork_destination_across_reopen() {
    use super::*;
    let sink = Arc::new(omgui_core::MemorySink::new());
    let config = SessionConfig { session_id: "branch".into(), ..Default::default() };
    let mut fork = Mapper::create(sink.clone(), &config).unwrap().expect_fork_init("source");
    let request = |id: Option<&str>| {
        let mut frame = json!({"type":"control_request", "request_id":"request",
            "request":{"subtype":"mcp_message","server_name":"test","message":{"method":"tools/call"}}});
        if let Some(id) = id { frame["session_id"] = json!(id); }
        frame
    };
    let check = |mapper: &mut Mapper, confirmed: bool| {
        for (id, accepted) in [(None, true), (Some("source"), false), (Some("foreign"), false), (Some("destination"), confirmed)] {
            let frame = request(id);
            assert_eq!(mapper.handle(frame.clone()).unwrap().is_some(), accepted);
            assert_eq!(mapper.accepts_frame("control_cancel_request", &frame), accepted);
        }
    };
    let init = || json!({"type":"system","subtype":"init","session_id":"destination"});
    check(&mut fork, false);
    fork.handle(init()).unwrap();
    check(&mut fork, true);
    let mut reopened = Mapper::attach(sink.clone(), &sink.dom()).unwrap().preserve_native_id();
    check(&mut reopened, false);
    reopened.handle(init()).unwrap();
    check(&mut reopened, true);
}

#[test]
fn startup_retries_preserve_session_state_and_scope_native_history() {
    use super::*;
    let sink = Arc::new(omgui_core::MemorySink::new());
    let config = SessionConfig { session_id: "retry-state".into(), model: Some("chosen".into()), ..Default::default() };
    let mut mapper = Mapper::create(sink, &config).unwrap();
    let root = mapper.ledger.session;
    mapper.native.native_id = Some("original".into());
    mapper.native.uncompacted.push(root);
    mapper.active_prompts.insert("failed-attempt".into());
    mapper.mcp_auth_required.insert("pending".into());
    for reason in [StartupRetry::FreshSession, StartupRetry::LegacyMcp] {
        let next = mapper.for_retry(reason);
        assert_eq!(next.ledger.session, root);
        assert!(Arc::ptr_eq(&next.sink, &mapper.sink));
        assert_eq!(next.session.model.as_deref(), Some("chosen"));
        assert!(next.active_prompts.is_empty());
        assert!(next.mcp_auth_required.is_empty());
        match reason {
            StartupRetry::FreshSession => {
                assert!(next.native_id().is_none());
                assert!(next.native.uncompacted.is_empty());
            }
            StartupRetry::LegacyMcp => {
                assert_eq!(next.native_id(), Some("original"));
                assert_eq!(next.native.uncompacted, [root]);
            }
        }
    }
}


#[test]
fn claude_rate_failure_distinguishes_proxy_cooldown_and_overload() {
    use super::rate_failure;
    assert_eq!(rate_failure("429: reset after 2h 15m."), Some(("rate_limited", Some(8_100))));
    assert_eq!(rate_failure("Reset after 1h2m3s"), Some(("rate_limited", Some(3_723))));
    assert_eq!(rate_failure("429: reset after 529s"), Some(("rate_limited", Some(529))));
    assert_eq!(rate_failure("HTTP 529: reset after 429s"), Some(("overloaded", Some(429))));
    assert_eq!(rate_failure("API Error: 429, service overloaded"), Some(("rate_limited", None)));
    assert_eq!(rate_failure("request 529 timed out"), None);
    assert_eq!(rate_failure("529 overloaded"), Some(("overloaded", None)));
    assert_eq!(rate_failure("error reference 14290"), None);
    for duration in ["5m 2h", "500ms", "1h 500ms", "1m2", "1hour", "2m.5s", "3m2x"] {
        assert_eq!(rate_failure(&format!("429: reset after {duration}")), Some(("rate_limited", None)), "{duration}");
    }
}

use super::*;

#[test]
fn shell_summary_is_written_once_on_either_side_of_the_final_read() {
    for drain_first in [false, true] {
        let sink = Arc::new(omgui_core::MemorySink::new());
        let config = SessionConfig { session_id: "shell-summary".into(), ..Default::default() };
        let mut mapper = Mapper::create(sink.clone(), &config).unwrap();
        mapper.handle(json!({"type":"system","subtype":"task_started","task_id":"shell","task_type":"local_bash"})).unwrap();
        mapper.handle(json!({"type":"system","subtype":"task_updated","task_id":"shell","patch":{"status":"completed"}})).unwrap();
        let poll = mapper.shell_tasks(false).pop().unwrap();
        assert!(poll.final_read);
        let notification = json!({"type":"system","subtype":"task_notification","task_id":"shell","status":"failed","summary":"Command finished"});
        if !drain_first {
            mapper.handle(notification.clone()).unwrap();
        }
        mapper.shell_output(poll, Some("last line".into())).unwrap();
        mapper.handle(notification.clone()).unwrap();
        mapper.handle(notification).unwrap();
        let dom = sink.dom();
        let job = dom.iter().find(|node| node.kind == E::Job).unwrap();
        assert_eq!(job.text, "last line\nCommand finished");
        assert_eq!(job.str_attr(attr::STATUS), Some("done"));
    }
}

#[test]
fn claude_task_plan_updates_only_when_its_tool_succeeds() {
    let sink = Arc::new(omgui_core::MemorySink::new());
    let config = SessionConfig { session_id: "task-list-fixture".into(), ..Default::default() };
    let mut mapper = Mapper::create(sink.clone(), &config).unwrap();
    mapper.open_turn(&owner_prompt("plan"), "turn").unwrap();
    let use_tool = |mapper: &mut Mapper, id, name, input: Value| {
        mapper.handle(json!({"type":"assistant","message":{"id":id,"content":[
            {"type":"tool_use","id":id,"name":name,"input":input}
        ]}})).unwrap();
    };
    let tool_result = |mapper: &mut Mapper, id, text, failed| {
        mapper.handle(json!({"type":"user","message":{"content":[
            {"type":"tool_result","tool_use_id":id,"content":text,"is_error":failed}
        ]}})).unwrap();
    };

    use_tool(&mut mapper, "create", "TaskCreate", json!({"subject":"Test the plan"}));
    tool_result(&mut mapper, "create", "Task #1 created successfully: Test the plan", false);
    use_tool(&mut mapper, "update-rejected", "TaskUpdate", json!({"taskId":"1","status":"completed"}));
    tool_result(&mut mapper, "update-rejected", "Denied", true);
    let state = || sink.dom().iter().find(|node| node.kind == E::Todo)
        .and_then(|node| node.str_attr(attr::STATE).map(str::to_owned)).unwrap();
    assert_eq!(state(), TodoState::Pending.as_str());

    use_tool(&mut mapper, "update-accepted", "TaskUpdate", json!({"taskId":"1","status":"completed"}));
    tool_result(&mut mapper, "update-accepted", "Task updated", false);
    assert_eq!(state(), TodoState::Done.as_str());
    mapper.handle(json!({"type":"stream_event","event":{"type":"message_start",
        "message":{"id":"usage","usage":{"input_tokens":17}}}})).unwrap();
    mapper.handle(json!({"type":"result","subtype":"error","is_error":true,
        "result":"429 rate limit","modelUsage":{"model":{"contextWindow":200_000}}})).unwrap();
    assert_eq!(state(), TodoState::Done.as_str());
    let dom = sink.dom();
    let usage = dom.iter().find(|node| node.str_attr(attr::TYPE) == Some("Context usage")).unwrap();
    assert_eq!(usage.text, "17 / 200000 context tokens");
    let notice = dom.iter().find(|node| node.str_attr(attr::TYPE) == Some("rate_limit")).unwrap();
    assert_eq!(notice.str_attr("failure"), Some("rate_limited"));
    assert_eq!(usage.parent, notice.parent);
}

#[test]
fn claude_rate_notices_use_effective_overage_and_preserve_explicit_errors() {
    let sink = Arc::new(omgui_core::MemorySink::new());
    let mut mapper = Mapper::create(sink.clone(), &SessionConfig { session_id: "limits".into(), ..Default::default() }).unwrap();
    mapper.open_turn(&owner_prompt("work"), "turn").unwrap();
    for (key, value) in [("overageStatus", json!("allowed")), ("overageStatus", json!("allowed_warning")),
        ("isUsingOverage", json!(true)), ("overageInUse", json!(true))] {
        let info = json!({"status":"rejected", "rateLimitType":"five_hour", key:value});
        mapper.handle(json!({"type":"rate_limit_event","rate_limit_info":info})).unwrap();
    }
    mapper.handle(json!({"type":"rate_limit_event","rate_limit_info":{"status":"allowed"}})).unwrap();
    let notices = || sink.dom().iter().filter(|n| n.str_attr(attr::TYPE) == Some("rate_limit")).map(|n| n.text.clone()).collect::<Vec<_>>();
    assert!(notices().is_empty());
    mapper.handle(json!({"type":"rate_limit_event","rate_limit_info":{
        "status":"rejected","rateLimitType":"seven_day","overageStatus":"rejected"
    }})).unwrap();
    mapper.handle(json!({"type":"result","subtype":"error","result":"529 overloaded","rate_limit_info":{
        "status":"rejected","isUsingOverage":true
    }})).unwrap();
    assert_eq!(notices(), ["Claude 7-day limit: rejected", "Claude API is overloaded (529) — 529 overloaded"]);
}

#[test]
fn claude_advisor_usage_separates_latest_message_context_from_billing() {
    let sink = Arc::new(omgui_core::MemorySink::new());
    let mut mapper = Mapper::create(sink.clone(), &SessionConfig { session_id: "advisor".into(), ..Default::default() }).unwrap();
    mapper.open_turn(&owner_prompt("work"), "turn").unwrap();
    let mut stream = |event| { mapper.handle(json!({"type":"stream_event","event":event})).unwrap(); };
    stream(json!({"type":"message_start","message":{"id":"one","usage":{
        "input_tokens":900, "iterations":[{"type":"message","input_tokens":90},{"type":"advisor","input_tokens":700},
            {"type":"message","input_tokens":100,"output_tokens":5,"cache_read_input_tokens":10},{"type":"advisor","input_tokens":80}],
        "cache_creation":{"ephemeral_1h_input_tokens":12}
    }}}));
    stream(json!({"type":"message_delta","usage":{"iterations":[{"type":"message"},{"type":"advisor"},
        {"type":"message","input_tokens":null,"cache_read_input_tokens":0,"output_tokens":9}]}}));
    stream(json!({"type":"message_delta","usage":{"output_tokens":800}}));
    for iterations in [json!([]), json!([{"type":"advisor","input_tokens":600}])] {
        stream(json!({"type":"message_delta","usage":{"output_tokens":800,"iterations":iterations}}));
    }
    let context = || sink.dom().iter().find(|n| n.str_attr(attr::TYPE) == Some("Context usage")).unwrap().text.clone();
    assert_eq!(context(), "109 context tokens, 12 1-hour cache tokens");
    stream(json!({"type":"message_delta","usage":{"iterations":[{"type":"message"},{"type":"advisor"},
        {"type":"message"},{"type":"advisor"},{"type":"message","input_tokens":88}]}}));
    assert_eq!(context(), "88 context tokens, 12 1-hour cache tokens");
    stream(json!({"type":"message_start","message":{"id":"two","usage":{"input_tokens":49}}}));
    mapper.handle(json!({"type":"result","subtype":"success","usage":{"input_tokens":900,"output_tokens":800}})).unwrap();
    let dom = sink.dom();
    assert_eq!(context(), "49 context tokens");
    let billed = dom.iter().find(|n| n.kind == E::Usage).unwrap();
    assert_eq!(billed.int_attr(attr::INPUT_TOKENS), Some(900));
    assert_eq!(billed.int_attr(attr::OUTPUT_TOKENS), Some(800));
}

#[test]
fn claude_context_usage_honors_the_configured_target_and_clears_between_turns() {
    let sink = Arc::new(omgui_core::MemorySink::new());
    let config = SessionConfig {
        session_id: "context-fixture".into(),
        env: [("CLAUDE_CODE_AUTO_COMPACT_WINDOW".into(), "120k".into()),
            ("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE".into(), "50".into())].into_iter().collect(),
        ..Default::default()
    };
    let mut mapper = Mapper::create(sink.clone(), &config).unwrap();
    mapper.configure_context(&config);
    mapper.open_turn(&owner_prompt("first"), "turn-one").unwrap();
    mapper.handle(json!({"type":"stream_event","event":{"type":"message_start",
        "message":{"id":"msg-one","usage":{"input_tokens":1_000,"cache_read_input_tokens":2_000}}}})).unwrap();
    mapper.handle(json!({"type":"result","subtype":"success","modelUsage":{"model":{"contextWindow":200_000}}})).unwrap();
    let dom = sink.dom();
    let usage = dom.iter().find(|node| node.str_attr(attr::TYPE) == Some("Context usage")).unwrap();
    assert_eq!(usage.text, "3000 / 200000 context tokens, configured auto-compact target 60000 tokens");

    mapper.open_turn(&owner_prompt("second"), "turn-two").unwrap();
    mapper.handle(json!({"type":"result","subtype":"success"})).unwrap();
    assert_eq!(sink.dom().iter().filter(|node| node.str_attr(attr::TYPE) == Some("Context usage")).count(), 1);
}

#[test]
fn claude_stream_usage_keeps_known_counts_until_the_next_message() {
    let sink = Arc::new(omgui_core::MemorySink::new());
    let mut mapper = Mapper::create(sink.clone(), &SessionConfig { session_id: "partial-usage".into(), ..Default::default() }).unwrap();
    mapper.open_turn(&owner_prompt("first"), "turn").unwrap();
    let rows = || sink.dom().iter().filter(|node| node.str_attr(attr::TYPE) == Some("Context usage"))
        .map(|node| node.text.clone()).collect::<Vec<_>>();
    let mut stream = |event| { mapper.handle(json!({"type":"stream_event","event":event})).unwrap(); };
    stream(json!({"type":"message_start","message":{"id":"one","usage":{
        "input_tokens":100, "output_tokens":4, "cache_read_input_tokens":50, "cache_creation_input_tokens":20,
        "cache_creation":{"ephemeral_5m_input_tokens":15, "ephemeral_1h_input_tokens":5}
    }}}));
    stream(json!({"type":"message_delta","usage":{
        "input_tokens":null, "output_tokens":7, "cache_read_input_tokens":0, "cache_creation_input_tokens":null,
        "cache_creation":{"ephemeral_5m_input_tokens":null, "ephemeral_1h_input_tokens":0}
    }}));
    assert_eq!(rows(), ["127 context tokens, 15 5-minute cache tokens"]);
    stream(json!({"type":"message_start","message":{"id":"two"}}));
    assert!(rows().is_empty());
    stream(json!({"type":"message_delta","usage":{"input_tokens":null}}));
    stream(json!({"type":"message_stop"}));
    mapper.handle(json!({"type":"result","subtype":"success","usage":{"output_tokens":300}})).unwrap();
    assert!(rows().is_empty());
    assert_eq!(sink.dom().iter().filter(|node| node.kind == E::Usage).count(), 1);
}

#[test]
fn claude_reporting_uses_the_current_stream_and_ignores_an_old_terminal_result() {
    let sink = Arc::new(omgui_core::MemorySink::new());
    let mut mapper = Mapper::create(sink.clone(), &SessionConfig {
        session_id: "replaced-stream".into(), model: Some("configured".into()), ..Default::default()
    }).unwrap();
    mapper.open_turn(&owner_prompt("first"), "turn-one").unwrap();
    mapper.handle(json!({"type":"stream_event","event":{"type":"message_start",
        "message":{"id":"first","model":"configured","usage":{"input_tokens":1_000}}}})).unwrap();
    mapper.handle(json!({"type":"result","subtype":"success","user_message_uuid":"turn-one",
        "modelUsage":{"configured":{"contextWindow":200_000}}})).unwrap();

    mapper.open_turn(&owner_prompt("second"), "turn-two").unwrap();
    mapper.handle(json!({"type":"stream_event","event":{"type":"message_start",
        "message":{"id":"tool-use","model":"configured","usage":{"input_tokens":21,
            "cache_creation":{"ephemeral_5m_input_tokens":10}}}}})).unwrap();
    mapper.handle(json!({"type":"stream_event","event":{"type":"message_start",
        "message":{"id":"response","model":"actual"}}})).unwrap();
    mapper.handle(json!({"type":"stream_event","event":{"type":"message_delta","usage":{"output_tokens":7}}})).unwrap();
    mapper.handle(json!({"type":"result","subtype":"error","user_message_uuid":"turn-one",
        "is_error":true,"result":"529 overloaded",
        "modelUsage":{"actual":{"contextWindow":100_000}}})).unwrap();

    let dom = sink.dom();
    let rows = |dom: &Dom| dom.iter().filter(|node| node.str_attr(attr::TYPE) == Some("Context usage"))
        .map(|node| node.text.clone()).collect::<Vec<_>>();
    assert_eq!(rows(&dom), ["1000 / 200000 context tokens", "7 context tokens"]);
    assert!(!dom.iter().any(|node| node.str_attr(attr::TYPE) == Some("rate_limit")));
    assert_eq!(mapper.state(), SessionState::Running);

    mapper.handle(json!({"type":"result","subtype":"error","user_message_uuid":"turn-two",
        "is_error":true,"result":"429 rate limit","modelUsage":{
            "configured":{"contextWindow":200_000}, "actual":{"contextWindow":1_000_000}
        }})).unwrap();
    let dom = sink.dom();
    assert_eq!(rows(&dom), ["1000 / 200000 context tokens", "7 / 1000000 context tokens"]);
    let notices: Vec<_> = dom.iter().filter(|node| node.str_attr(attr::TYPE) == Some("rate_limit")).collect();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].str_attr("failure"), Some("rate_limited"));
}

#[test]
fn an_independent_native_abort_keeps_the_next_steer_until_its_own_result() {
    let sink = Arc::new(omgui_core::MemorySink::new());
    let mut mapper = Mapper::create(sink.clone(), &SessionConfig::default()).unwrap();
    let first = mapper.open_turn(&owner_prompt("opening prompt"), "opening").unwrap();
    mapper.steer(owner_prompt("next turn"), "next").unwrap();
    mapper.handle(json!({"type":"result","terminal_reason":"aborted_streaming","user_message_uuid":"opening"})).unwrap();
    mapper.handle(json!({"type":"result","subtype":"success","user_message_uuid":"next"})).unwrap();
    let dom = sink.dom();
    assert_eq!(dom.get(first).unwrap().str_attr(attr::STATUS), Some("cancelled"));
    let user = dom.iter().find(|node| node.is_user_message() && node.str_attr(attr::ID) == Some("next")).unwrap();
    let turn = dom.iter().find(|node| node.kind == E::Turn && node.str_attr(attr::ID) == Some("next")).unwrap();
    assert_eq!(user.parent, turn.id);
    assert_eq!(turn.str_attr(attr::STATUS), Some("done"));
    assert!(!mapper.has_pending_steers());
}

#[test]
fn claude_steer_echoes_are_acknowledged_and_shutdown_cancels_unconsumed_steers() {
    let sink = Arc::new(omgui_core::MemorySink::new());
    let config = SessionConfig { session_id: "steer-fixture".into(), ..Default::default() };
    let mut mapper = Mapper::create(sink.clone(), &config).unwrap();
    mapper.open_turn(&owner_prompt("initial prompt"), "initial").unwrap();
    mapper.steer(owner_prompt("accepted steer"), "steer-one").unwrap();
    mapper.steer(owner_prompt("unconsumed steer"), "steer-two").unwrap();

    mapper.handle(json!({
        "type": "user", "uuid": "steer-one", "isReplay": true,
        "message": { "role": "user", "content": "accepted steer" }
    })).unwrap();
    mapper.handle(json!({"type":"result","subtype":"success"})).unwrap();

    let dom = sink.dom();
    assert!(mapper.has_pending_steers());
    assert_eq!(dom.iter().find(|node| node.str_attr(attr::ID) == Some("steer-two")).unwrap().str_attr(attr::STATUS), Some("streaming"));
    mapper.close_cancelled().unwrap();
    let dom = sink.dom();
    let statuses = |id| dom.iter().filter(|node| {
        node.kind == E::Message && node.str_attr(attr::ID) == Some(id)
    }).map(|node| node.str_attr(attr::STATUS)).collect::<Vec<_>>();
    assert_eq!(statuses("steer-one"), [Some(MessageStatus::Done.as_str())]);
    assert_eq!(statuses("steer-two"), [Some(MessageStatus::Cancelled.as_str())]);
}

#[test]
fn approval_without_linked_call_preserves_input_and_session_scope() {
    let sink = Arc::new(omgui_core::MemorySink::new());
    let mut mapper = Mapper::create(sink.clone(), &SessionConfig::default()).unwrap();
    let turn = mapper.open_turn(&owner_prompt("Check the current branch"), "turn").unwrap();
    let input = json!({"command": "git branch --show-current"});
    mapper.on_can_use_tool("permission-request", &json!({
        "tool_name": "Bash", "tool_use_id": "unseen-call", "description": "Show the current branch", "input": input,
        "permission_suggestions": [
            {"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "git branch *"}],
             "behavior": "allow", "destination": "localSettings"}
        ]
    }), true).unwrap();
    let dom = sink.dom();
    let card = dom.children_of_kind(turn, E::Decision).find(|node| node.is_waiting_decision()).unwrap();
    assert_eq!(card.text, "Show the current branch");
    let preview: Value = serde_json::from_str(card.str_attr("x-claude-decision-input").unwrap()).unwrap();
    assert_eq!(preview, input);
    let scope: Value = serde_json::from_str(card.str_attr("x-claude-session-permissions").unwrap()).unwrap();
    assert_eq!(scope[0]["rules"][0]["ruleContent"], "git branch *");
    assert_eq!(scope[0]["destination"], "session");
}

#[test]
fn allow_session_rewrites_suggestion_destinations_to_session() {
    let pending = Pending {
        request_id: "req-1".into(),
        kind: DecisionKind::Approval,
        tool: "Bash".into(),
        input: json!({"command": "ls"}),
        suggestions: Some(json!([
            {"type": "addRules", "rules": [{"toolName": "Bash"}], "behavior": "allow", "destination": "localSettings"},
            {"type": "addRules", "rules": [{"toolName": "Read"}], "behavior": "allow", "destination": "userSettings"},
            {"type": "setMode", "mode": "acceptEdits", "destination": "projectSettings"}
        ])),
        decisions: vec![(NodeId(1), Some(Answer { values: vec![answer::ALLOW_SESSION.into()], reason: None, by: "u".into() }))],
    };
    let resp = permission_response(&pending);
    let perms = resp["updatedPermissions"].as_array().unwrap();
    assert_eq!(perms.len(), 3);
    assert!(perms.iter().all(|p| p["destination"] == "session"));
    assert_eq!(perms[0]["rules"][0]["toolName"], "Bash");
    assert_eq!(perms[2]["mode"], "acceptEdits");
}
