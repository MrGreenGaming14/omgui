use omgui_contracts_harness::{CacheWarming, InterruptMode, QueueMode};
use super::*;

fn overlays(args: &[OsString]) -> Vec<String> {
    args.windows(2).filter(|w| w[0] == "--config").map(|w| std::fs::read_to_string(&w[1]).unwrap()).collect()
}

#[cfg(feature = "testing")]
#[tokio::test]
async fn explicit_or_unknown_goal_continuation_leaves_user_overlays_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    let fake = crate::testing::FakeProcess::install(cwd, "exit 88\n").unwrap();
    std::fs::write(cwd.join("help"), "").unwrap(); // Enable config probes in the fake.
    let adapter = OmpAdapterConfig { executable: fake.executable().to_owned(), ..OmpAdapterConfig::new("test", cwd.join("state")) };
    let session = SessionConfig {
        cwd: cwd.to_owned(), env: [("PI_CODING_AGENT_DIR".into(), cwd.to_string_lossy().into_owned())].into(),
        ..Default::default()
    };
    let user = std::env::join_paths(["first.yml", "last.yml"]).unwrap();
    let global_path = cwd.join("config.json");
    let project_path = cwd.join("project.json");
    for (global, project) in [
        (None, "{}"),
        (Some(r#"{"goal.continuationModes":{"value":[]}}"#), "{}"),
        (Some("{}"), r#"{"goal.continuationModes":{"value":["interactive"]}}"#),
        (Some("{}"), "[]"),
    ] {
        if let Some(global) = global { std::fs::write(&global_path, global).unwrap(); }
        std::fs::write(&project_path, project).unwrap();
        let mut options = adapter.spawn_options(&session, None).unwrap();
        options.env.push(("PI_CONFIG_FILES".into(), user.clone()));
        adapter.add_goal_default(&session, &mut options).await.unwrap();
        assert_eq!(
            options.env.iter().filter(|(key, _)| key == "PI_CONFIG_FILES").map(|(_, value)| value).collect::<Vec<_>>(),
            [&user],
            "global={global:?}, project={project}",
        );
        assert!(!adapter.state_dir.join("goal-continuation.yml").exists(), "an explicit or unknown setting must not become the default");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn failed_access_probe_is_unknown_and_preserves_verified_support() {
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("omp");
    let failed = dir.path().join("fail");
    omgui_util::exec::write_executable(&executable, r#"#!/bin/sh
case "$1" in
    --version) printf '%s\n' '19.4.1' ;;
    --help)
        if [ -f "${0%/*}/fail" ]; then
            printf '%2048s%s' '' 'help probe stderr' >&2
            exit 1
        fi
        printf '%s\n' '  --no-tools    load no MCP, extensions or custom tools'
        ;;
    *) exit 88 ;;
esac
"#).unwrap();
    let adapter = OmpAdapter::new(OmpAdapterConfig { executable: executable.clone(), ..OmpAdapterConfig::new("test", dir.path().join("state")) });
    let ready = adapter.availability().await;
    assert!(ready.is_ready());
    assert_eq!(adapter.delegation_access(), &[AccessLevel::ReadOnly]);

    std::fs::write(failed, "").unwrap();
    let unknown = adapter.availability().await;
    assert_eq!(unknown.status, AvailabilityStatus::Unknown);
    assert_eq!(unknown.detail.as_deref(), Some("probe_failed: --help exit 1"));
    assert_eq!(unknown.executable, ready.executable);
    assert_eq!(unknown.version, ready.version);
    assert_eq!(adapter.delegation_access(), &[AccessLevel::ReadOnly]);

    let failure = access_probe(tokio::process::Command::new(&executable), "--help", &[]).await.unwrap_err();
    assert_eq!(failure.stderr.len(), 2048);
    assert!(failure.stderr.ends_with("help probe stderr"));

    let config = SessionConfig {
        cwd: dir.path().to_owned(), session_id: "child".into(), delegated_access: Some(AccessLevel::ReadOnly),
        ..Default::default()
    };
    let error = adapter.start(config, Arc::new(MemorySink::new())).await.err().unwrap();
    assert_eq!(error.msg, "probe_failed: --help exit 1");
}

#[cfg(unix)]
#[tokio::test]
async fn delegated_launch_reports_target_and_source_config_probe_failures() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let checkout = dir.path().join("checkout");
    std::fs::create_dir(&source).unwrap();
    std::fs::create_dir(&checkout).unwrap();
    let executable = dir.path().join("omp");
    omgui_util::exec::write_executable(&executable, r#"#!/bin/sh
case "$*" in
    --help) printf '%s\n' '  --approval-mode <value>    always-ask|always-ask-cached|write|yolo' '  --no-extensions' ;;
    'config list --json') exec cat policy.json ;;
    *) exit 88 ;;
esac
"#).unwrap();
    let adapter = OmpAdapter::new(OmpAdapterConfig { executable, ..OmpAdapterConfig::new("test", dir.path().join("state")) });
    let config = SessionConfig {
        cwd: checkout.clone(), session_id: "child".into(), delegated_access: Some(AccessLevel::Edits),
        delegation_source_cwd: Some(source.clone()), ..Default::default()
    };
    let launch_error = || async {
        adapter.start(config.clone(), Arc::new(MemorySink::new())).await.err().unwrap().msg
    };

    // First the checkout probe fails, then the lead's probe fails.
    assert_eq!(launch_error().await, "probe_failed: config exit 1");
    std::fs::write(checkout.join("policy.json"), "{}").unwrap();
    assert_eq!(launch_error().await, "probe_failed: config exit 1");
    std::fs::write(source.join("policy.json"), "invalid JSON").unwrap();
    assert_eq!(launch_error().await, "probe_failed: config JSON exit 0");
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
fn disabled_lsp_excludes_automatic_diagnostics_too() {
    let dir = tempfile::tempdir().unwrap();
    let config = OmpAdapterConfig::new("owner", dir.path());
    let session = SessionConfig { disabled_tools: vec!["lsp".into()], ..Default::default() };
    let options = config.spawn_options(&session, None).unwrap();
    let tools = options.args.iter().find_map(|arg| arg.to_str()?.strip_prefix("--tools=")).unwrap();
    assert!(options.args.iter().any(|arg| arg == "--no-lsp"));
    assert!(!tools.split(',').any(|name| name == "lsp"));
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
fn sandbox_only_launch_keeps_the_workers_harness_off_host_tools() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = OmpAdapterConfig { memory: MemoryMode::OmpMemory, ..OmpAdapterConfig::new("owner", dir.path().join("state")) };
    config.approval_mode = Some("yolo".into());
    let session = SessionConfig {
        approval_mode: Some("yolo".into()), sandbox_only: true, disabled_tools: vec!["bash".into()], ..Default::default()
    };
    let opts = config.spawn_options(&session, None).unwrap();
    for flag in SANDBOX_FLAGS {
        assert!(opts.args.iter().any(|arg| arg == flag), "missing {flag}: {:?}", opts.args);
    }
    assert!(!opts.args.iter().any(|arg| arg.to_string_lossy().starts_with("--tools=")), "a worker gets no built-in tools: {:?}", opts.args);
    assert!(opts.args.windows(2).any(|pair| pair[0] == "--approval-mode" && pair[1] == "always-ask"), "the caller's yolo must not carry over: {:?}", opts.args);
    // A delegated level can never widen a worker's launch.
    let delegated = SessionConfig { delegated_access: Some(AccessLevel::Full), ..session };
    let opts = config.spawn_options(&delegated, None).unwrap();
    assert!(opts.args.iter().any(|arg| arg == "--no-tools"));
    assert!(opts.args.windows(2).any(|pair| pair[0] == "--approval-mode" && pair[1] == "always-ask"), "{:?}", opts.args);
}

#[test]
fn sandbox_launch_needs_every_isolation_flag_and_strict_no_tools() {
    const HELP: &str = r#"
  --no-tools    Allow only the built-in tools named in --tools; load no MCP,
                LSP, extensions, custom tools or memory
  --no-extensions    Disable extension discovery
  --no-lsp    Disable language servers
  --no-skills    Disable skills
  --no-prewalk    Disable prewalk
  --no-rules    Disable rules
  --no-context-files    Disable context files
  --no-title    Disable session titles
  --approval-mode=<value>    Override tools.approvalMode for this session (always-ask|always-ask-cached|write|yolo)
"#;
    assert!(sandbox_support(HELP));
    assert!(!sandbox_support(&HELP.replace("load no MCP,", "run tools,")), "no-tools must promise no MCP");
    assert!(!sandbox_support(&HELP.replace("(always-ask|always-ask-cached|write|yolo)", "(write|yolo)")), "always-ask must be available");
    for flag in &SANDBOX_FLAGS[1..] {
        assert!(!sandbox_support(&HELP.replace(flag, "--unrelated")), "{flag} must be required");
    }
}

#[test]
fn sandbox_policy_allows_only_registered_host_tools() {
    let tool = |name: &str| ToolSpec {
        name: name.into(), description: String::new(), input_schema: json!({}), read_only: false, destructive: false,
        run: Arc::new(|_, _| Box::pin(async { Ok(omgui_contracts_base::tools::ToolOutput::text("")) })),
    };
    let tools = vec![tool("sandbox_bash"), tool("sandbox_read")];
    let policy = sandbox_policy(&tools);
    assert_eq!((policy["extensions"].clone(), policy["mcp"]["enableProjectConfig"].clone()), (json!([]), json!(false)));
    assert_eq!(policy["tools"]["approval"], json!({"sandbox_bash": "allow", "sandbox_read": "allow"}));
    assert_eq!(unexpected_tool(&[json!({"name": "sandbox_read"}), json!({"name": "bash"})], &tools), Some("bash"));
    assert_eq!(unexpected_tool(&[json!({"name": "sandbox_bash"}), json!({"name": "sandbox_read"})], &tools), None);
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
fn broker_routes_native_rust_only_and_keeps_credentials_private() {
    let dir = tempfile::tempdir().unwrap();
    let config = OmpAdapterConfig::new("owner", dir.path());
    let route = omgui_contracts_harness::LspBroker {
        command: std::env::current_exe().unwrap(), endpoint: "127.0.0.1:12345".parse().unwrap(), token: "private-lsp-credential".into(),
    };
    let mut session = SessionConfig {
        cwd: dir.path().to_owned(), lsp_broker: Some(route.clone()), approval_mode: Some("yolo".into()),
        ..Default::default()
    };
    let (opts, plugin) = config.spawn_options_with_mcp(&session, None).unwrap();
    let plugin = plugin.unwrap();
    let root = plugin.path().to_owned();
    let env = |name: &str| &opts.env.iter().find(|(key, _)| key == name).unwrap().1;
    assert_eq!(env("OMGUI_LSP_ENDPOINT"), "127.0.0.1:12345");
    assert_eq!(env("PI_DISABLE_LSPMUX"), "1");
    let token = Path::new(env("OMGUI_LSP_TOKEN_FILE"));
    assert_eq!(token.parent(), Some(root.as_path()));
    assert_eq!(std::fs::read_to_string(token).unwrap(), route.token);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(token).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert!(!format!("{session:?} {:?} {:?}", opts.args, opts.env).contains(&route.token));
    assert!(!opts.args.iter().any(|arg| arg == "--append-system-prompt" || arg == "--no-lsp"));
    assert!(opts.args.windows(2).any(|pair| pair[0] == "--approval-mode" && pair[1] == "yolo"));
    let lsp: Json = serde_json::from_slice(&std::fs::read(root.join(".lsp.json")).unwrap()).unwrap();
    let bridge = Path::new(lsp["servers"]["rust-analyzer"]["command"].as_str().unwrap());
    assert!(bridge.is_absolute() && bridge.is_file());
    #[cfg(unix)]
    {
        assert_eq!(bridge, root.join("rust-analyzer"));
        assert_eq!(std::fs::read_link(bridge).unwrap(), route.command);
    }
    assert_eq!(lsp, json!({"servers":{"rust-analyzer":{"command":bridge,"args":["lsp-bridge"]}}}));
    let policy: Json = serde_json::from_str(overlays(&opts.args).last().unwrap()).unwrap();
    assert_eq!(policy["lsp"]["shared"], false);
    assert_eq!(policy["task"]["workerThreads"], 0);
    assert!(policy.get("tools").is_none());
    drop(plugin);
    assert!(!root.exists());

    session.approval_mode = None;
    session.delegated_access = Some(AccessLevel::Full);
    session.delegation_source_cwd = Some(session.cwd.clone());
    session.env.insert("OMGUI_LSP_TOKEN_FILE".into(), "parent-token".into());
    session.env.insert("OMGUI_LSP_ENDPOINT".into(), "parent-endpoint".into());
    session.env.insert("OMGUI_LSP_TOKEN".into(), "parent-secret".into());
    let (worker, plugin) = config.spawn_options_with_mcp(&session, None).unwrap();
    let worker_root = plugin.unwrap();
    assert_ne!(worker_root.path(), root);
    assert!(worker.args.iter().any(|arg| arg == "--omgui-shared-lsp"));
    assert!(worker.args.windows(2).any(|pair| pair[0] == "--approval-mode" && pair[1] == "yolo"));
    assert!(!worker.env.iter().any(|(_, value)| value.to_string_lossy().starts_with("parent-")));
    assert_eq!(std::fs::read_to_string(worker_root.path().join("lsp-token")).unwrap(), route.token);
    session.approval_mode = Some("yolo".into());
    session.delegated_access = None;

    session.mcp_servers.push(McpServerSpec { name: "loa".into(), transport: McpTransport::Http {
        url: "http://127.0.0.1:9/loa".into(), headers: Default::default(),
    }});
    let (opts, plugin) = config.spawn_options_with_mcp(&session, None).unwrap();
    let plugin = plugin.unwrap();
    assert_eq!(opts.args.iter().filter(|arg| *arg == "--plugin-dir").count(), 1);
    assert!(plugin.path().join(".mcp.json").is_file() && plugin.path().join(".lsp.json").is_file());
}

#[test]
fn broker_never_leaks_into_restricted_sandbox_or_unrouted_omp() {
    let dir = tempfile::tempdir().unwrap();
    let config = OmpAdapterConfig::new("owner", dir.path());
    let mut session = SessionConfig {
        cwd: dir.path().to_owned(), lsp_broker: Some(omgui_contracts_harness::LspBroker {
            command: std::env::current_exe().unwrap(), endpoint: "127.0.0.1:12345".parse().unwrap(), token: "secret".into(),
        }),
        env: [("OMGUI_LSP_TOKEN_FILE".into(), "inherited".into())].into(), ..Default::default()
    };
    let check = |session: &SessionConfig| {
        let (options, plugin) = config.spawn_options_with_mcp(session, None).unwrap();
        assert!(plugin.is_none());
        assert!(!options.env.iter().any(|(key, _)| key.to_string_lossy().starts_with("OMGUI_LSP_")));
        assert!(options.env_remove.iter().any(|key| key == "OMGUI_LSP_TOKEN_FILE"));
        if session.lsp_broker.is_some() { assert!(options.args.iter().any(|arg| arg == "--no-lsp")); }
    };
    for access in [AccessLevel::Full, AccessLevel::ReadOnly, AccessLevel::Ask, AccessLevel::Edits] {
        session.delegated_access = Some(access);
        check(&session);
    }
    session.delegation_source_cwd = Some(session.cwd.clone());
    for access in [AccessLevel::ReadOnly, AccessLevel::Ask, AccessLevel::Edits] {
        session.delegated_access = Some(access);
        check(&session);
    }
    session.delegated_access = None;
    session.approval_mode = Some("always-ask".into());
    check(&session);
    session.approval_mode = Some("yolo".into());
    session.disabled_tools.push("read".into());
    check(&session);
    session.disabled_tools.clear();
    session.sandbox_only = true;
    check(&session);
    session.sandbox_only = false;
    session.app_plan = true;
    check(&session);
    session.app_plan = false;
    session.lsp_broker = None;
    check(&session);
}

#[test]
fn broker_configuration_fails_closed_before_writing_a_credential() {
    let dir = tempfile::tempdir().unwrap();
    let mut route = omgui_contracts_harness::LspBroker {
        command: std::env::current_exe().unwrap(), endpoint: "127.0.0.1:0".parse().unwrap(), token: "secret".into(),
    };
    let reject = |route: &omgui_contracts_harness::LspBroker| {
        let mut opts = SpawnOptions::new("omp");
        let error = crate::omp::configure_lsp_broker(route, dir.path(), dir.path(), &mut opts).unwrap_err();
        assert!(opts.env.is_empty() && opts.args.is_empty() && dir.path().read_dir().unwrap().next().is_none());
        error
    };
    assert_eq!(reject(&route).msg, "OMGUI shared LSP endpoint is unavailable");
    route.endpoint = "192.0.2.1:12345".parse().unwrap();
    assert_eq!(reject(&route).code, Errc::InvalidArgument);
    route.endpoint = "[::1]:12345".parse().unwrap();
    route.command = "omgui-bridge".into();
    assert_eq!(reject(&route).code, Errc::InvalidArgument);
    route.command = dir.path().join("missing");
    assert_eq!(reject(&route).code, Errc::NotFound);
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
fn rpc_session_effort_preserves_auto_over_the_effective_level() {
    let state: rpc::SessionState = serde_json::from_value(json!({
        "sessionId": "s", "configuredThinkingLevel": "auto", "thinkingLevel": "high"
    })).unwrap();
    assert_eq!(state.configured_effort(), Some("auto"));
    let legacy: rpc::SessionState = serde_json::from_value(json!({
        "sessionId": "s", "thinkingLevel": "medium"
    })).unwrap();
    assert_eq!(legacy.configured_effort(), Some("medium"));
}

#[test]
fn omp_commands_serialize_and_results_deserialize() {
    let cases: &[(Command, Json)] = &[
        (Command::SetModel { provider: "openai".into(), model_id: "gpt-5".into(), role: None }, json!({"type":"set_model","provider":"openai","modelId":"gpt-5"})),
        (Command::SetModel { provider: "openai".into(), model_id: "gpt-5".into(), role: Some("plan".into()) }, json!({"type":"set_model","provider":"openai","modelId":"gpt-5","role":"plan"})),
        (Command::SetSessionName { name: "Demo".into() }, json!({"type":"set_session_name","name":"Demo"})),
        (Command::ClearContext, json!({"type":"clear_context"})),
        (Command::CancelSubagent { subagent_id: "sa-1".into() }, json!({"type":"cancel_subagent","subagentId":"sa-1"})),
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
    let check = |option, expected: Json| {
        assert_eq!(serde_json::to_value(option_command(option)).unwrap(), expected);
    };
    for enabled in [false, true] {
        check(SessionOption::Fast(enabled), json!({"type":"set_fast_mode","enabled":enabled}));
        check(SessionOption::Slow(enabled), json!({"type":"set_slow_mode","enabled":enabled}));
        check(SessionOption::AutoCompaction(enabled), json!({"type":"set_auto_compaction","enabled":enabled}));
        check(SessionOption::AutoRetry(enabled), json!({"type":"set_auto_retry","enabled":enabled}));
    }
    for (mode, name) in [(CacheWarming::Off, "off"), (CacheWarming::Idle, "idle"), (CacheWarming::Streaming, "streaming")] {
        check(SessionOption::CacheWarming(mode), json!({"type":"set_cache_warming","mode":name}));
    }
    for (mode, name) in [(QueueMode::All, "all"), (QueueMode::OneAtATime, "one-at-a-time")] {
        check(SessionOption::Steering(mode), json!({"type":"set_steering_mode","mode":name}));
        check(SessionOption::FollowUp(mode), json!({"type":"set_follow_up_mode","mode":name}));
    }
    for (mode, name) in [(InterruptMode::Immediate, "immediate"), (InterruptMode::Wait, "wait")] {
        check(SessionOption::Interrupt(mode), json!({"type":"set_interrupt_mode","mode":name}));
    }
}

#[cfg(all(feature = "testing", unix))]
fn native_worker_config() -> NativeWorkerConfig {
    NativeWorkerConfig {
        attempt_id: "attempt-1".into(),
        prompt: "Review the diff.".into(),
        model: Some("provider/model".into()),
        effort: None,
        access: AccessLevel::ReadOnly,
    }
}

#[cfg(all(feature = "testing", unix))]
#[tokio::test]
async fn native_worker_private_lane_scopes_tools_and_revokes_cancelled_attempts() {
    use crate::testing::FakeProcess;
    use omgui_contracts_base::tools::ToolOutput;
    use omgui_contracts_harness::NativeWorkerState;

    let dir = tempfile::tempdir().unwrap();
    let omp = FakeProcess::install(dir.path(), r#"> {"type":"ready"}
jam > {"type":"ready","protocolVersion":1,"supportsJamWorkers":true,"jamWorkerAccess":["read-only","full"]}
jam < start_jam_worker start
jam > {"type":"host_tool_call","id":"early","jamAttemptId":"attempt-1","toolName":"identity","arguments":{"attemptId":"other-worker","sessionId":"lead"}}
jam < early
jam > {"type":"host_tool_call","id":"lead-only","jamAttemptId":"attempt-1","toolName":"lead_only","arguments":{}}
jam < lead-only
jam > {"type":"host_tool_call","id":"unknown","jamAttemptId":"other-worker","toolName":"identity","arguments":{}}
jam < unknown
jam > {"type":"host_tool_call","id":"invalid","jamAttemptId":null,"toolName":"identity","arguments":{}}
jam < invalid
jam > {"type":"host_tool_call","id":"missing","toolName":"identity","arguments":{"jamAttemptId":"attempt-1"}}
jam < missing
> {"type":"host_tool_call","id":"spoof","jamAttemptId":"attempt-1","toolName":"identity","arguments":{}}
< spoof
> {"type":"host_tool_call","id":"lead","toolName":"identity","arguments":{"jamAttemptId":"attempt-1"}}
< lead
jam > {"type":"response","id":"{{start}}","command":"start_jam_worker","success":true,"data":{"workerId":"native-7","state":"running"}}
jam < start_jam_worker sibling
jam > {"type":"host_tool_call","id":"sibling-call","jamAttemptId":"other-worker","toolName":"identity","arguments":{"jamAttemptId":"attempt-1"}}
jam < sibling-call
jam > {"type":"response","id":"{{sibling}}","command":"start_jam_worker","success":true,"data":{"workerId":"native-8","state":"running"}}
jam < cancel_jam_worker cancel
jam > {"type":"response","id":"{{cancel}}","command":"cancel_jam_worker","success":true,"data":{"workerId":"native-7","state":"running"}}
jam < get_jam_worker query
jam > {"type":"response","id":"{{query}}","command":"get_jam_worker","success":true,"data":{"workerId":"native-7","state":"cancelled"}}
jam < get_jam_worker missing
jam > {"type":"host_tool_call","id":"stale","jamAttemptId":"attempt-1","toolName":"identity","arguments":{}}
jam < stale
jam > {"type":"host_tool_call","id":"still-live","jamAttemptId":"other-worker","toolName":"identity","arguments":{}}
jam < still-live
jam > {"type":"response","id":"{{missing}}","command":"get_jam_worker","success":false,"code":"unknown_jam_worker","error":"Unknown jam worker"}
"#).unwrap();
    let identity = |ctx: CallCtx, _: Json| async move { Ok(ToolOutput::text(ctx.session_id)) };
    let mut opts = SpawnOptions::new(omp.executable());
    opts.ctx.session_id = "lead".into();
    opts.jam_extension = Some(dir.path().join("jam-launcher.ts"));
    opts.host_tools = vec![
        ToolSpec::typed("identity", "Caller identity", identity),
        ToolSpec::typed("lead_only", "Lead-only identity", identity),
    ];
    let (client, _events) = RpcClient::spawn(opts).await.unwrap();
    assert_eq!(client.native_worker_access(), [AccessLevel::ReadOnly]);
    let mut elevated = native_worker_config();
    elevated.access = AccessLevel::Full;
    assert_eq!(client.start_native_worker(elevated, Vec::new()).await.unwrap_err().code, Errc::Unsupported);
    let tool = ToolSpec::typed("identity", "Worker identity", identity);
    let parameters = tool.input_schema.clone();
    let started = client.start_native_worker(native_worker_config(), vec![tool]).await.unwrap();
    assert_eq!((started.worker_id.as_str(), started.state), ("native-7", NativeWorkerState::Running));
    assert_eq!(client.start_native_worker(native_worker_config(), Vec::new()).await.unwrap_err().code, Errc::Conflict);
    let mut sibling = native_worker_config();
    sibling.attempt_id = "other-worker".into();
    let tool = ToolSpec::typed("identity", "Sibling identity", identity);
    assert_eq!(client.start_native_worker(sibling, vec![tool]).await.unwrap().worker_id, "native-8");
    assert_eq!(client.cancel_native_worker("attempt-1").await.unwrap().state, NativeWorkerState::Running);
    assert_eq!(client.native_worker_status("attempt-1").await.unwrap().state, NativeWorkerState::Cancelled);
    assert_eq!(client.native_worker_status("nonexistent").await.unwrap_err().code, Errc::NotFound);
    client.shutdown(Duration::from_secs(1)).await;

    let mut frames = omp.received_on_jam_lane();
    let start = frames.remove(0);
    assert_eq!(start, json!({
        "type":"start_jam_worker", "id":start["id"], "attemptId":"attempt-1",
        "prompt":"Review the diff.", "model":"provider/model", "access":"read-only",
        "tools":[{"name":"identity","description":"Worker identity","parameters":parameters,"loadMode":"essential"}]
    }));
    let response = |id| frames.iter().find(|frame| frame["type"] == "host_tool_result" && frame["id"] == id).unwrap();
    assert_eq!(response("early")["result"]["content"][0]["text"], "attempt-1");
    assert_eq!(response("sibling-call")["result"]["content"][0]["text"], "other-worker");
    assert_eq!(response("still-live")["result"]["content"][0]["text"], "other-worker");
    for id in ["lead-only", "unknown", "invalid", "missing", "stale"] {
        assert_eq!(response(id)["isError"], true, "{id}");
    }
    let commands: Vec<_> = frames.iter().filter(|frame| frame["type"] != "host_tool_result").map(|frame| {
        (frame["type"].as_str().unwrap(), frame["attemptId"].as_str().unwrap())
    }).collect();
    assert_eq!(commands, [
        ("start_jam_worker", "other-worker"), ("cancel_jam_worker", "attempt-1"),
        ("get_jam_worker", "attempt-1"), ("get_jam_worker", "nonexistent"),
    ]);
    let stdio = omp.received();
    assert_eq!(stdio.len(), 2, "worker commands must not happen on stdio");
    assert_eq!(stdio[0]["id"], "spoof");
    assert_eq!(stdio[0]["isError"], true);
    assert_eq!(stdio[1]["id"], "lead");
    assert_eq!(stdio[1]["result"]["content"][0]["text"], "lead");
}

#[cfg(all(feature = "testing", unix))]
#[tokio::test]
async fn native_worker_requires_a_valid_private_handshake_without_disabling_stdio() {
    use crate::testing::FakeProcess;

    let dir = tempfile::tempdir().unwrap();
    let ready = |version, supported, access: &str| json!({
        "type":"ready", "protocolVersion":version, "supportsJamWorkers":supported, "jamWorkerAccess":[access],
    });
    for (install_extension, private_ready) in [
        (false, None),
        (true, None),
        (true, Some(ready(2, true, "read-only"))),
        (true, Some(ready(1, false, "read-only"))),
        (true, Some(ready(1, true, "unrecognized"))),
    ] {
        let mut script = format!("> {}\n", ready(1, true, "read-only"));
        if let Some(private_ready) = private_ready {
            script.push_str(&format!("jam > {private_ready}\n"));
        }
        script.push_str(concat!(
            "< get_state status\n",
            "> {\"type\":\"response\",\"id\":\"{{status}}\",\"command\":\"get_state\",\"success\":true,\"data\":{\"mode\":\"stdio\"}}\n",
        ));
        let omp = FakeProcess::install(dir.path(), &script).unwrap();
        let mut opts = SpawnOptions::new(omp.executable());
        opts.env.push(("OMGUI_JAM_FD".into(), "3".into()));
        opts.jam_extension = install_extension.then(|| dir.path().join("jam-launcher.ts"));
        let (client, _events) = RpcClient::spawn(opts).await.unwrap();
        assert!(client.native_worker_access().is_empty());
        assert_eq!(client.start_native_worker(native_worker_config(), Vec::new()).await.unwrap_err().code, Errc::Unsupported);
        assert_eq!(client.request::<Json>(Command::GetState).await.unwrap(), json!({"mode":"stdio"}));
        client.shutdown(Duration::from_secs(1)).await;
        assert_eq!(omp.env().get("OMGUI_JAM_FD").map(String::as_str), install_extension.then_some("3"));
        assert!(omp.received_on_jam_lane().is_empty());
    }
}

#[cfg(all(feature = "testing", unix))]
#[tokio::test]
async fn app_plan_rejects_unsafe_or_unverified_roster() {
    use crate::testing::FakeProcess;

    const HELP: &str = r#"
  --no-tools    Allow only the built-in tools named in --tools; load no MCP,
                LSP, extensions, custom tools or memory
  --no-extensions    Disable extension discovery
  --no-lsp    Disable language servers
  --no-skills    Disable skills
  --no-prewalk    Disable prewalk
  --no-rules    Disable rules
  --no-context-files    Disable context files
  --no-title    Disable session titles
  --approval-mode=<value>    Override tools.approvalMode for this session (always-ask|always-ask-cached|write|yolo)
"#;
    let script = |state: &str| {
        let mut script = crate::testing::handshake_v2();
        for command in ["set_event_filter", "set_subagent_subscription", "set_ask_dialog"] {
            script.push_str(&format!("< {command} {command}\n> {{\"type\":\"response\",\"id\":\"{{{{{command}}}}}\",\"command\":\"{command}\",\"success\":true,\"data\":{{}}}}\n"));
        }
        script.push_str(&format!("< get_state get_state\n> {{\"type\":\"response\",\"id\":\"{{{{get_state}}}}\",\"command\":\"get_state\",\"success\":true,\"data\":{state}}}\n"));
        script.push_str("< live_stop live_stop\n> {\"type\":\"response\",\"id\":\"{{live_stop}}\",\"command\":\"live_stop\",\"success\":false,\"error\":\"Unknown command: live_stop\"}\n");
        script
    };
    let launch = |dir: &std::path::Path, help: &str, state: &str| {
        let fake = FakeProcess::install(dir, &script(state)).unwrap();
        std::fs::write(dir.join("help"), help).unwrap();
        std::fs::write(dir.join("version"), "19.5.0\n").unwrap();
        let adapter = OmpAdapter::new(OmpAdapterConfig {
            executable: fake.executable().to_owned(), ..OmpAdapterConfig::new("owner", dir.join("state"))
        });
        (adapter, fake)
    };
    let plan = |dir: &std::path::Path| SessionConfig {
        session_id: "plan".into(), cwd: dir.to_owned(), app_plan: true,
        approval_mode: Some("always-ask".into()), ..Default::default()
    };

    // Without verified --no-tools isolation a read-only launch can't be proven.
    let dir = tempfile::tempdir().unwrap();
    let (adapter, _) = launch(dir.path(), "  --no-tools    Run the named tools.", r#"{"sessionId":"native-1","isStreaming":false}"#);
    let error = adapter.start(plan(dir.path()), Arc::new(MemorySink::new())).await.err().unwrap();
    assert_eq!(error.code, Errc::Unsupported);
    assert!(error.msg.contains("verified read-only plan session"), "{}", error.msg);

    // A missing or wider startup roster fails closed before any prompt is sent.
    for (state, code, needle) in [
        (r#"{"sessionId":"native-1","isStreaming":false}"#, Errc::Unsupported, "read-only roster"),
        (r#"{"sessionId":"native-1","isStreaming":false,"dumpTools":[{"name":"read"},{"name":"bash"}]}"#, Errc::PermissionDenied, "bash"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (adapter, fake) = launch(dir.path(), HELP, state);
        let error = adapter.start(plan(dir.path()), Arc::new(MemorySink::new())).await.err().unwrap();
        assert_eq!(error.code, code, "{}", error.msg);
        assert!(error.msg.contains(needle), "{}", error.msg);
        assert!(!fake.args().is_empty(), "the roster is checked on the running process");
    }

    // A malformed entry is an unverifiable roster, not a passing one.
    let dir = tempfile::tempdir().unwrap();
    let state = r#"{"sessionId":"native-1","isStreaming":false,"dumpTools":[{"name":"read"},{"description":"missing name"}]}"#;
    let (adapter, _) = launch(dir.path(), HELP, state);
    let error = adapter.start(plan(dir.path()), Arc::new(MemorySink::new())).await.err().unwrap();
    assert_eq!(error.code, Errc::PermissionDenied, "{}", error.msg);
    assert!(error.msg.contains("unnamed tool"), "{}", error.msg);

    // Only the verified read built-ins survive, and approvals always ask.
    let dir = tempfile::tempdir().unwrap();
    let state = json!({"sessionId":"native-1","isStreaming":false,"dumpTools":[{"name":"read"},{"name":"glob"}]}).to_string();
    let (adapter, fake) = launch(dir.path(), HELP, &state);
    let mut config = plan(dir.path());
    config.disabled_tools = vec!["grep".into()];
    let session = adapter.start(config, Arc::new(MemorySink::new())).await.unwrap();
    let args = fake.args();
    for flag in SANDBOX_FLAGS { assert!(args.iter().any(|arg| arg == flag), "missing {flag}: {args:?}"); }
    assert!(args.iter().any(|arg| arg == "--tools=read,glob"), "{args:?}");
    assert!(args.windows(2).any(|pair| pair[0] == "--approval-mode" && pair[1] == "always-ask"), "{args:?}");
    assert!(!args.iter().any(|arg| arg == "--plugin-dir"), "a plan launch never loads MCP plugins: {args:?}");
    session.shutdown().await.unwrap();

    // Without exact built-in selection the verified fallback is zero native tools.
    let dir = tempfile::tempdir().unwrap();
    let zero_help = HELP.replace("Allow only the built-in tools named in --tools; load no MCP,", "load no MCP,");
    let (adapter, fake) = launch(dir.path(), &zero_help, r#"{"sessionId":"native-1","isStreaming":false,"dumpTools":[]}"#);
    let session = adapter.start(plan(dir.path()), Arc::new(MemorySink::new())).await.unwrap();
    let args = fake.args();
    assert!(args.iter().any(|arg| arg == "--no-tools"), "{args:?}");
    assert!(!args.iter().any(|arg| arg.starts_with("--tools=")), "zero tools are the fallback: {args:?}");
    session.shutdown().await.unwrap();
}
