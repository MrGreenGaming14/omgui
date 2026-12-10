use omgui_contracts_harness::{CacheWarming, InterruptMode, QueueMode};
use super::*;

fn overlays(args: &[OsString]) -> Vec<String> {
    args.windows(2).filter(|w| w[0] == "--config").map(|w| std::fs::read_to_string(&w[1]).unwrap()).collect()
}

#[test]
fn omp_memory_skips_context_and_refused_built_ins_are_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let session = SessionConfig { context: Some("Ctx".into()), disabled_tools: vec!["bash".into()], ..Default::default() };
    let config = OmpAdapterConfig { memory: MemoryMode::OmpMemory, ..OmpAdapterConfig::new("owner", dir.path()) };
    let mut opts = config.spawn_options(&session, Some("f.jsonl")).unwrap();
    assert!(!opts.args.iter().any(|a| a == "--append-system-prompt"));
    assert!(overlays(&opts.args).is_empty());
    assert!(opts.args.windows(2).any(|w| w[0] == "--resume" && w[1] == "f.jsonl"));
    assert!(drop_unavailable_tools(&mut opts, "Error: Built-in tools unavailable in this session: find, lsp."));
    let tools = opts.args.last().unwrap().to_string_lossy().into_owned();
    assert!(tools.starts_with("--tools=read,") && !tools.contains("find") && !tools.contains("lsp") && !tools.contains("bash"), "{tools}");
    assert!(!drop_unavailable_tools(&mut opts, "Error: Built-in tool unavailable in this session: find."));
}

#[test]
fn delegated_tool_refusals_do_not_restore_default_tools() {
    let dir = tempfile::tempdir().unwrap();
    let config = OmpAdapterConfig::new("owner", dir.path());
    let mut session = SessionConfig {
        cwd: dir.path().join("worktree"), delegated_access: Some(AccessLevel::ReadOnly),
        disabled_tools: DEFAULT_TOOLS.iter().filter(|&&tool| tool != "find").map(|&tool| tool.to_owned()).collect(),
        ..Default::default()
    };
    let mut opts = config.spawn_options(&session, None).unwrap();
    opts.args.push(tools_arg(&["find"]));
    assert_eq!(opts.cwd.as_deref(), Some(session.cwd.as_path()));
    assert!(drop_unavailable_tools(&mut opts, "Error: Built-in tools unavailable in this session: find."));
    let assert_empty_native_set = |opts: SpawnOptions| {
        assert_eq!(opts.args.iter().filter(|arg| *arg == "--no-tools").count(), 1);
        assert!(opts.args.iter().all(|arg| !arg.to_string_lossy().starts_with("--tools=")));
    };
    assert_empty_native_set(opts);
    session.disabled_tools.push("find".into());
    assert_empty_native_set(config.spawn_options(&session, None).unwrap());
}

#[test]
fn both_task_and_subagent_disable_native_task() {
    let dir = tempfile::tempdir().unwrap();
    let config = OmpAdapterConfig::new("owner", dir.path());
    for disabled in ["task", "subagent"] {
        let session = SessionConfig { disabled_tools: vec![disabled.into()], ..Default::default() };
        let opts = config.spawn_options(&session, None).unwrap();
        let tools = opts.args.iter().find_map(|arg| arg.to_str()?.strip_prefix("--tools=")).unwrap();
        assert!(tools.split(',').any(|tool| tool == "read"), "{tools}");
        assert!(!tools.split(',').any(|tool| matches!(tool, "task" | "subagent")), "{tools}");

        let settings = json!({"tools.approvalMode":{"value":"write"},"tools.approval":{"value":{}},"bash.patterns":{"value":[]}});
        let (_, policy) = writable_policy(&settings, AccessLevel::Edits, &session).unwrap();
        assert_eq!(policy["tools"]["approval"]["task"], "deny");
    }
}

#[test]
fn omp_launch_discards_approval_modes_from_other_adapters() {
    let dir = tempfile::tempdir().unwrap();
    let session = SessionConfig { approval_mode: Some("acceptEdits".into()), ..Default::default() };
    let mut config = OmpAdapterConfig::new("owner", dir.path());
    config.approval_mode = Some("always-ask".into());
    let args = config.spawn_options(&session, None).unwrap().args;
    assert!(args.windows(2).any(|w| w[0] == "--approval-mode" && w[1] == "always-ask"));
    config.approval_mode = Some("bypassPermissions".into());
    assert!(!config.spawn_options(&session, None).unwrap().args.iter().any(|arg| arg == "--approval-mode"));
}

#[test]
fn omp_allows_read_only_host_tools_and_still_asks_for_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let tool = |name: &str, read_only, destructive| ToolSpec {
        name: name.into(), description: String::new(), input_schema: json!({}), read_only, destructive,
        run: std::sync::Arc::new(|_, _| Box::pin(async { Ok(omgui_contracts_base::tools::ToolOutput::text("")) })),
    };
    let session = SessionConfig {
        session_id: "s1".into(),
        host_tools: vec![tool("board_post", true, false), tool("delegate", false, false), tool("bash", true, false), tool("delete", true, true)],
        ..Default::default()
    };
    let config = OmpAdapterConfig { memory: MemoryMode::OmpMemory, ..OmpAdapterConfig::new("owner", dir.path()) };
    let overlay = |session: &SessionConfig| {
        overlays(&config.spawn_options(session, None).unwrap().args).pop().unwrap()
    };
    let policy: Json = serde_json::from_str(&overlay(&session)).unwrap();
    assert_eq!(policy["tools"]["approval"], json!({"board_post": "allow"}));
    let session = SessionConfig { host_tools: vec![tool("delegate", false, false)], ..session };
    assert!(overlays(&config.spawn_options(&session, None).unwrap().args).is_empty());
}

#[test]
fn omp_routes_host_delegate_to_native_tasks_by_default_only_outside_capped_access() {
    let dir = tempfile::tempdir().unwrap();
    let config = OmpAdapterConfig { memory: MemoryMode::OmpMemory, ..OmpAdapterConfig::new("owner", dir.path()) };
    let mut session = SessionConfig {
        instructions: Some("Keep the operator's instructions.".into()),
        host_tools: vec![ToolSpec {
            name: "delegate".into(), description: String::new(), input_schema: json!({}), read_only: false, destructive: false,
            run: Arc::new(|_, _| Box::pin(async { unreachable!() })),
        }],
        ..Default::default()
    };
    let prompt = |session: &SessionConfig| {
        let opts = config.spawn_options(session, None).unwrap();
        let path = &opts.args.windows(2).find(|pair| pair[0] == "--append-system-prompt").unwrap()[1];
        std::fs::read_to_string(path).unwrap()
    };
    let ordinary = prompt(&session);
    assert!(ordinary.starts_with("Keep the operator's instructions.\n\n"));
    assert!(ordinary.contains("built-in `task` tool") && ordinary.contains("explicitly requested separate CLI session"));
    for access in [AccessLevel::ReadOnly, AccessLevel::Ask, AccessLevel::Edits] {
        session.delegated_access = Some(access);
        assert_eq!(prompt(&session), "Keep the operator's instructions.");
    }
}

#[test]
fn omp_serves_session_mcp_servers_from_a_plugin_dir() {
    let dir = tempfile::tempdir().unwrap();
    let config = OmpAdapterConfig::new("owner", dir.path());
    let session = SessionConfig {
        session_id: "child".into(), cwd: dir.path().to_owned(),
        mcp_servers: vec![McpServerSpec { name: "loa".into(), transport: McpTransport::Http {
            url: "http://127.0.0.1:9/loa".into(),
            headers: std::collections::BTreeMap::from([("Authorization".to_owned(), "Bearer token".to_owned())]),
        }}],
        ..Default::default()
    };
    let (options, plugin) = config.spawn_options_with_mcp(&session, None).unwrap();
    let plugin = plugin.expect("a per-launch MCP plugin directory");
    let pair = options.args.windows(2).find(|pair| pair[0] == "--plugin-dir").expect("--plugin-dir");
    assert_eq!(PathBuf::from(&pair[1]), plugin.path());
    let mcp: Json = serde_json::from_slice(&std::fs::read(plugin.path().join(".mcp.json")).unwrap()).unwrap();
    assert_eq!(mcp["mcpServers"]["loa"]["type"], "http");
    assert_eq!(mcp["mcpServers"]["loa"]["url"], "http://127.0.0.1:9/loa");
    assert_eq!(mcp["mcpServers"]["loa"]["headers"]["Authorization"], "Bearer token");
    assert_eq!(mcp["mcpServers"]["loa"]["timeout"], 1_560_000);
    let presentation: Json = serde_json::from_str(overlays(&options.args).last().unwrap()).unwrap();
    assert_eq!(presentation, json!({"tools":{"commands":false},"mcp":{"evalNamespaces":false}}));
    let context_path = &options.args.windows(2).find(|pair| pair[0] == "--append-system-prompt").unwrap()[1];
    let context = std::fs::read_to_string(context_path).unwrap();
    assert!(context.contains("built-in `task` tool") && context.contains("not as a fallback"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(plugin.path()).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(plugin.path().join(".mcp.json")).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let root = plugin.path().to_owned();
    drop(plugin);
    assert!(!root.exists(), "dropping the session removes the bearer token from disk");

    let mut session = session;
    session.mcp_servers[0].name = "user-mcp".into();
    let (options, _plugin) = config.spawn_options_with_mcp(&session, None).unwrap();
    assert_eq!(overlays(&options.args), overlays(&config.spawn_options(&session, None).unwrap().args),
        "a session with only user MCP servers keeps its own tool presentation");
    assert!(!options.args.iter().any(|arg| arg == "--append-system-prompt"));
}

#[test]
fn rpc_commands_and_picker_mapping() {
    let nav = serde_json::to_value(Command::NavigateTree { entry_id: "e1".into() }).unwrap();
    assert_eq!(nav, json!({"type": "navigate_tree", "entryId": "e1"}));
    let goal = serde_json::to_value(Command::Goal { op: GoalOp::Create { objective: "ship it".into(), token_budget: Some(5000) } }).unwrap();
    assert_eq!(goal, json!({"type": "goal", "op": "create", "objective": "ship it", "token_budget": 5000}));
    let picker = serde_json::to_value(Command::GetModelPicker { query: None, limit: Some(10_000) }).unwrap();
    assert_eq!(picker, json!({"type": "get_model_picker", "limit": 10000}));
    let ev: Event = serde_json::from_value(json!({"type": "advisor_cost_changed"})).unwrap();
    assert_eq!(ev, Event::AdvisorCostChanged);
    let gev: Event = serde_json::from_value(json!({"type": "goal_updated", "goal": {"id": "g1", "objective": "test", "status": "active", "tokensUsed": 42, "tokenBudget": 100}})).unwrap();
    assert!(matches!(gev, Event::GoalUpdated { goal: Some(g) } if g.objective == "test" && g.tokens_used == 42 && g.token_budget == Some(100)));
    let row = RpcModelPickerRow { provider: "anthropic".into(), id: "claude".into(), name: "Claude".into(), thinking: vec!["low".into(), "high".into()] };
    let m = picker_model(&row);
    assert_eq!(m.id, "anthropic/claude");
    assert_eq!(m.efforts, vec!["low", "high"]);
    let tree = vec![json!({
        "entry": {"id": "u1", "type": "message", "message": {"role": "user", "content": "first"}},
        "children": [
            {"entry": {"id": "u2-old", "type": "message", "message": {"role": "user", "content": "abandoned"}}, "children": []},
            {"entry": {"id": "u2-live", "type": "message", "message": {"role": "user", "content": "active"}}, "children": []}
        ]
    })];
    assert_eq!(branch_user_messages(&tree, "u2-live"), vec![("u1".into(), "first".into()), ("u2-live".into(), "active".into())]);
}

#[test]
fn omp_commands_serialize_and_results_deserialize() {
    let cases: &[(Command, Json)] = &[
        (Command::SetModel { provider: "openai".into(), model_id: "gpt-5".into(), role: None }, json!({"type":"set_model","provider":"openai","modelId":"gpt-5"})),
        (Command::SetModel { provider: "openai".into(), model_id: "gpt-5".into(), role: Some("plan".into()) }, json!({"type":"set_model","provider":"openai","modelId":"gpt-5","role":"plan"})),
        (Command::SetSessionName { name: "Demo".into() }, json!({"type":"set_session_name","name":"Demo"})),
        (Command::ClearContext, json!({"type":"clear_context"})),
        (Command::CancelSubagent { subagent_id: "sa-1".into() }, json!({"type":"cancel_subagent","subagentId":"sa-1"})),
        (Command::SetFastMode { enabled: true }, json!({"type":"set_fast_mode","enabled":true})),
        (Command::SetSlowMode { enabled: false }, json!({"type":"set_slow_mode","enabled":false})),
        (Command::SetAutoCompaction { enabled: true }, json!({"type":"set_auto_compaction","enabled":true})),
        (Command::SetAutoRetry { enabled: false }, json!({"type":"set_auto_retry","enabled":false})),
        (Command::SetCacheWarming { mode: CacheWarming::Streaming }, json!({"type":"set_cache_warming","mode":"streaming"})),
        (Command::SetSteeringMode { mode: QueueMode::OneAtATime }, json!({"type":"set_steering_mode","mode":"one-at-a-time"})),
        (Command::SetFollowUpMode { mode: QueueMode::All }, json!({"type":"set_follow_up_mode","mode":"all"})),
        (Command::SetInterruptMode { mode: InterruptMode::Immediate }, json!({"type":"set_interrupt_mode","mode":"immediate"})),
        (Command::Bash { command: "ls".into(), exclude_from_context: None }, json!({"type":"bash","command":"ls"})),
        (Command::Bash { command: "pwd".into(), exclude_from_context: Some(true) }, json!({"type":"bash","command":"pwd","excludeFromContext":true})),
        (Command::AbortBash, json!({"type":"abort_bash"})),
        (Command::PredictWord { text: "Hello wor".into(), cursor: 9 }, json!({"type":"predict_word","text":"Hello wor","cursor":9})),
        (Command::PredictWordFeedback { text: "Hello".into(), cursor: 5, suggestion: " world".into(), accepted: false }, json!({"type":"predict_word_feedback","text":"Hello","cursor":5,"suggestion":" world","accepted":false})),
        (Command::RemoveQueuedMessage { message: "Use the parser".into(), queue: QueuedQueue::Steering }, json!({"type":"remove_queued_message","message":"Use the parser","queue":"steering"})),
        (Command::RemoveQueuedMessage { message: "Then test".into(), queue: QueuedQueue::FollowUp }, json!({"type":"remove_queued_message","message":"Then test","queue":"followUp"})),
        (Command::PromoteQueuedMessage { message: "Then test".into() }, json!({"type":"promote_queued_message","message":"Then test"})),
        (Command::DictationStart { capture_id: "cap-1".into() }, json!({"type":"dictation_start","captureId":"cap-1"})),
        (Command::DictationStop, json!({"type":"dictation_stop"})),
        (Command::Btw { question: "why".into(), record_id: None }, json!({"type":"btw","question":"why"})),
        (Command::Btw { question: "why".into(), record_id: Some("r1".into()) }, json!({"type":"btw","question":"why","recordId":"r1"})),
        (Command::BtwCancel { record_id: None }, json!({"type":"btw_cancel"})),
        (Command::BtwCancel { record_id: Some("r1".into()) }, json!({"type":"btw_cancel","recordId":"r1"})),
        (Command::GetBtwHistory, json!({"type":"get_btw_history"})),
    ];
    for (cmd, expected) in cases {
        assert_eq!(serde_json::to_value(cmd).unwrap(), *expected);
    }
    let queue: Event = serde_json::from_value(json!({"type": "queue_update", "steering": ["a"], "followUp": ["b", "c"]})).unwrap();
    assert_eq!(queue, Event::QueueUpdate { steering: vec!["a".into()], follow_up: vec!["b".into(), "c".into()] });
    let state: Event = serde_json::from_value(json!({"type": "dictation_state", "captureId": "cap-1", "state": "recording"})).unwrap();
    assert_eq!(state, Event::DictationState { capture_id: "cap-1".into(), state: "recording".into() });
    let transcript: Event = serde_json::from_value(json!({"type": "dictation_transcript", "captureId": "cap-1", "text": "hello there"})).unwrap();
    assert_eq!(transcript, Event::DictationTranscript { capture_id: "cap-1".into(), text: "hello there".into() });
    let end: Event = serde_json::from_value(json!({"type": "dictation_end", "captureId": "cap-1", "text": "hello there"})).unwrap();
    assert_eq!(end, Event::DictationEnd { capture_id: "cap-1".into(), text: "hello there".into(), error: None });
    let failed: Event = serde_json::from_value(json!({"type": "dictation_end", "captureId": "cap-1", "text": "", "error": "stt.enabled is false"})).unwrap();
    assert_eq!(failed, Event::DictationEnd { capture_id: "cap-1".into(), text: String::new(), error: Some("stt.enabled is false".into()) });
    let btw: Event = serde_json::from_value(json!({"type": "btw_record", "record": {"id": "r1", "question": "why", "answer": "", "status": "running", "leafId": null}})).unwrap();
    assert_eq!(btw, Event::BtwRecord { record: BtwRecord { id: "r1".into(), question: "why".into(), answer: String::new(), status: "running".into(), ..BtwRecord::default() } });
    let delta: Event = serde_json::from_value(json!({"type": "btw_delta", "recordId": "r1", "delta": "Two "})).unwrap();
    assert_eq!(delta, Event::BtwDelta { record_id: "r1".into(), delta: "Two ".into() });
    let bash: BashResult = serde_json::from_value(json!({"output": "ok\n", "exitCode": 0, "cancelled": false})).unwrap();
    assert_eq!((bash.output.as_str(), bash.exit_code, bash.cancelled), ("ok\n", Some(0), false));
    let restored: RestoredQueue = serde_json::from_value(json!({"steering": [{"text": "a", "images": []}], "followUp": [{"text": "b"}]})).unwrap();
    assert_eq!((restored.steering[0].text.as_str(), restored.follow_up[0].text.as_str()), ("a", "b"));
}

#[test]
fn option_commands_serialize() {
    let options = [
        SessionOption::Fast(true), SessionOption::Fast(false),
        SessionOption::Slow(true), SessionOption::Slow(false),
        SessionOption::AutoCompaction(true), SessionOption::AutoCompaction(false),
        SessionOption::AutoRetry(true), SessionOption::AutoRetry(false),
        SessionOption::CacheWarming(CacheWarming::Off), SessionOption::CacheWarming(CacheWarming::Streaming), SessionOption::CacheWarming(CacheWarming::Idle),
        SessionOption::Steering(QueueMode::All), SessionOption::Steering(QueueMode::OneAtATime),
        SessionOption::FollowUp(QueueMode::All), SessionOption::FollowUp(QueueMode::OneAtATime),
        SessionOption::Interrupt(InterruptMode::Immediate), SessionOption::Interrupt(InterruptMode::Wait),
    ];
    for opt in options {
        assert!(serde_json::to_value(option_command(opt)).unwrap()["type"].is_string());
    }
}
