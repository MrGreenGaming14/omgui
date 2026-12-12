//! Stock OMP RPC agents, a loopback-only scripted model and real rust-analyzer processes.
#![cfg(target_os = "linux")]

use futures::future::join_all;
use omgui_app::Application;
use omgui_bus::{Authorize, JournalOptions, NodeKey, SessionId, Store};
use omgui_contracts_base::{delegation::AccessLevel, tools::ToolRun};
use omgui_contracts_harness::{Adapter, Capabilities, SessionConfig};
use omgui_core::{Dom, Draft};
use omgui_harness::{
    omp::{configure_lsp_broker, rpc::SpawnOptions},
    testing::ScriptedAdapter,
};
use omgui_mcp::bridge::{OmpBridgeConfig, OmpExecutor};
use omgui_session::library::Library;
use omgui_settings::app::ApprovalPreference;
use sha2::{Digest, Sha256};
use omgui_util::{
    error::{Errc, Result, fail},
    exec::{shell_quote, which, write_executable},
};
use serde_json::{Value, json};
use std::{
    env, fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    process::Command,
    time::{sleep, timeout},
};

const LIB: &str = "pub mod calls;

pub fn value() -> u32 {
    7
}

pub fn offset() -> u32 {
    3
}

pub trait Score {}
pub struct Counter;
impl Score for Counter {}
pub fn pass(item: Counter) -> Counter { item }
";
const CALLS: &str = "pub fn first() -> u32 {
    crate::value()
}

pub fn second() -> u32 {
    crate::offset()
}

pub fn third() -> u32 {
    crate::value()
}
";

struct Local;
impl Authorize for Local {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> {
        fail(Errc::PermissionDenied, "local only")
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "Linux, git, cargo, rust-analyzer and OMP on PATH; set OMGUI_LSP_BRIDGE to the absolute omgui-bridge executable"]
async fn native_lsp_shares_only_compatible_worktrees() {
    if env::var_os("OMGUI_LSP_TEST_CHILD").is_some() {
        timeout(Duration::from_secs(180), exercise(&env::current_dir().unwrap())).await.expect("live LSP deadline");
        return;
    }

    // Re-exec so even the app's daemon launcher inherits no user settings, credentials,
    // session IDs or socket addresses. Never mutate the test runner's environment.
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path().canonicalize().unwrap();
    let bridge = PathBuf::from(env::var_os("OMGUI_LSP_BRIDGE").expect("set OMGUI_LSP_BRIDGE"));
    assert!(bridge.is_absolute() && bridge.is_file());
    let real = which("rust-analyzer").expect("rust-analyzer on PATH");
    let wrapper = d.join("rust-analyzer");
    // Also put the probe first on PATH: a private fallback must not escape the count.
    write_executable(&wrapper, format!(r#"#!/bin/sh
case "$1" in --version|-V) ;; *) echo "$$ $PPID" >> {} ;; esac
exec {} "$@"
"#, shell_quote(d.join("analyzers").to_str().unwrap()), shell_quote(real.to_str().unwrap()))).unwrap();
    let path = env::var_os("PATH").unwrap();
    let path = env::join_paths(std::iter::once(d.clone()).chain(env::split_paths(&path))).unwrap();
    let mut child = Command::new(env::current_exe().unwrap());
    child.current_dir(&d).args(["--ignored", "--nocapture"]).kill_on_drop(true)
        .env_clear().env("PATH", path).env("HOME", &d)
        .env("PI_CODING_AGENT_DIR", d.join("agent"))
        .env("OMP_DAEMON_DIR", d.join("daemon"))
        .env("CARGO_HOME", d.join("cargo")).env("CARGO_NET_OFFLINE", "true")
        .env("OMGUI_LSP_TEST_CHILD", "1").env("OMGUI_LSP_BRIDGE", bridge);
    if let Some(home) = env::var_os("HOME") { child.env("RUSTUP_HOME", PathBuf::from(home).join(".rustup")); }
    for key in ["RUSTUP_HOME", "RUSTUP_TOOLCHAIN", "LD_LIBRARY_PATH"] {
        if let Some(value) = env::var_os(key) { child.env(key, value); }
    }
    let status = timeout(Duration::from_secs(200), child.status()).await.unwrap().unwrap();
    assert!(status.success(), "isolated test: {status}");
}

async fn worktrees(d: &Path) -> (PathBuf, PathBuf) {
    let root = d.join("main");
    let other = d.join("other");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("Cargo.toml"), "[package]\nname = 'sample'\nversion = '0.1.0'\nedition = '2021'\n").unwrap();
    fs::write(root.join("src/lib.rs"), LIB).unwrap();
    fs::write(root.join("src/calls.rs"), CALLS).unwrap();
    for args in [
        &["init", "-q"][..], &["add", "Cargo.toml", "src"],
        &["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-qm", "fixture"],
        &["worktree", "add", "-q", "--detach", "../other", "HEAD"],
    ] {
        assert!(Command::new("git").args(args).current_dir(&root).kill_on_drop(true).status().await.unwrap().success());
    }
    // Same commit, same paths and names, different reference locations.
    fs::write(other.join("src/calls.rs"), format!("// alternate checkout\n\n{CALLS}")).unwrap();
    (root, other)
}

struct Agent {
    id: String,
    pid: u32,
    lsp: ToolRun,
    other: bool,
}

impl Agent {
    async fn start(app: &Application, adapter: &ScriptedAdapter, root: &Path, number: usize, other: bool) -> Self {
        // Use the normal Jam scheduler and delegated launch lane, including
        // board and lead checks, rather than synthesizing a Full child config.
        let id = if number == 1 {
            let lead = "agent-0";
            app.orchestration_boards().unwrap().create(lead, "lead", "full").unwrap();
            let graph = "[[node]]\nid = 'worker'\nprompt = 'Find references.'\noutcomes = ['ok']\naccess = 'full'\nexecution = 'session'\n";
            let run = app.apply_jam_graph(lead, None, graph, false, None).unwrap();
            timeout(Duration::from_secs(10), async {
                loop {
                    let worker = app.jam_run(lead, &run).unwrap().nodes.into_iter().find_map(|node| node.session);
                    if let Some(id) = worker && app.binding(&id).is_some() { break id; }
                    sleep(Duration::from_millis(20)).await;
                }
            }).await.expect("trusted Full Jam worker did not bind")
        } else {
            let id = format!("agent-{number}");
            app.start("omp", SessionConfig {
                session_id: id.clone(), cwd: root.into(), approval_mode: Some("yolo".into()), ..Default::default()
            }).await.unwrap();
            id
        };
        let config = adapter.seen().configs.into_iter().find(|c| c.session_id == id).unwrap();
        assert_eq!(config.delegated_access, (number == 1).then_some(AccessLevel::Full));
        let route = config.lsp_broker.expect("Full OMP session missing LSP route");
        if number == 1 {
            let lead = adapter.seen().configs.remove(0).lsp_broker.unwrap();
            assert!(route.token != lead.token && route.endpoint != lead.endpoint);
        }
        let state = env::current_dir().unwrap().join(&id);
        let plugin = state.join("plugin");
        fs::DirBuilder::new().recursive(true).mode(0o700).create(&plugin).unwrap();
        let mut options = SpawnOptions::new("omp");
        options.env.push(("PI_CODING_AGENT_DIR".into(), state.join("agent").into()));
        configure_lsp_broker(&route, root, &plugin, &mut options).unwrap();

        // OmpExecutor supplies --offline, the local provider and real RPC prompt/tool events.
        // Its blanket --no-extensions would disable the app's explicit routing guard.
        let mut executor = OmpBridgeConfig::new(root, &state);
        executor.tools = vec!["lsp".into()];
        executor.env = options.env;
        executor.program = state.join("launch");
        let args = options.args.iter().map(|arg| shell_quote(arg.to_str().unwrap())).collect::<Vec<_>>().join(" ");
        write_executable(&executor.program, format!(r#"#!/bin/sh
echo $$ > "${{0%/*}}/pid"
for arg do
    shift
    if [ "$arg" != --no-extensions ]; then set -- "$@" "$arg"; fi
done
exec omp "$@" {args}
"#)).unwrap();
        let mut tools = OmpExecutor::start(&executor).await.unwrap().tools();
        let pid = fs::read_to_string(state.join("pid")).unwrap().trim().parse().unwrap();
        Self { id, pid, lsp: tools.pop().unwrap().run, other }
    }

    async fn call(&self, args: Value) -> String {
        let started = Instant::now();
        let output = timeout(Duration::from_secs(35), (self.lsp)(Default::default(), args.clone())).await
            .unwrap_or_else(|_| panic!("{}: timed out: {args}", self.id)).unwrap();
        let text = output.joined_text();
        println!("{} pid={} {} {:?}", self.id, self.pid, args["action"], started.elapsed());
        assert!(!output.is_error, "{}: {args}: {text}", self.id);
        text
    }

    async fn references(&self, offset: bool) {
        let (name, line) = if offset { ("offset", 7) } else { ("value", 3) };
        let result = self.call(json!({"action":"references", "file":"src/lib.rs", "symbol":name, "line":line})).await;
        let expected = match (self.other, offset) {
            (false, false) => &["src/calls.rs:10:12", "src/calls.rs:2:12"][..],
            (false, true) => &["src/calls.rs:6:12"],
            (true, false) => &["src/calls.rs:12:12", "src/calls.rs:4:12"],
            (true, true) => &["src/calls.rs:8:12"],
        };
        let mut actual: Vec<_> = result.lines().map(str::trim).filter(|s| s.starts_with("src/calls.rs:")).collect();
        actual.sort_unstable();
        assert_eq!(actual, expected, "{} {name}: {result}", self.id);
    }
}

fn launches() -> Vec<(u32, u32)> {
    fs::read_to_string("analyzers").expect("no analyzer launch").lines().map(|line| {
        let (pid, daemon) = line.split_once(' ').unwrap();
        (pid.parse().unwrap(), daemon.parse().unwrap())
    }).collect()
}

fn rss(pid: u32) -> u64 {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    status.lines().find_map(|line| line.strip_prefix("VmRSS:")).unwrap().split_whitespace().next().unwrap().parse().unwrap()
}

async fn concurrent(agents: &[Agent], expected: usize) {
    let start = Instant::now();
    // Interleave distinct queries: returning the right count to the wrong caller is a failure.
    join_all(agents.iter().enumerate().map(|(i, agent)| agent.references(i % 2 == 1))).await;
    let elapsed = start.elapsed();
    let pids = launches();
    assert_eq!(pids.len(), expected, "unexpected analyzer launches: {pids:?}");
    let agent_rss: u64 = agents.iter().map(|a| rss(a.pid)).sum();
    println!("{} concurrent agents: {elapsed:?}, aggregate OMP RSS {agent_rss} KiB", agents.len());
    for (pid, daemon) in pids { report(pid, daemon); }
}

fn report(pid: u32, daemon: u32) {
    let cmd = fs::read(format!("/proc/{daemon}/cmdline")).unwrap();
    assert!(cmd.split(|&b| b == 0).any(|arg| arg == b"__omp_worker_daemon"), "unbrokered analyzer {pid}");
    println!("analyzer pid={pid} RSS {} KiB, daemon pid={daemon} RSS {} KiB", rss(pid), rss(daemon));
}

async fn edit_and_navigate(root: &Path, writer: &Agent, peer: &Agent) {
    let symbols = peer.call(json!({"action":"symbols", "file":"src/lib.rs"})).await;
    assert!(symbols.contains("value") && symbols.contains("offset"), "{symbols}");
    let hover = peer.call(json!({"action":"hover", "file":"src/calls.rs", "line":2, "symbol":"value"})).await;
    assert!(hover.contains("u32"), "{hover}");
    let workspace = peer.call(json!({"action":"symbols","file":"*","query":"Counter"})).await;
    assert!(workspace.contains("Counter") && workspace.contains("src/lib.rs:12:"), "{workspace}");
    let implementation = peer.call(json!({"action":"implementation","file":"src/lib.rs","symbol":"Score","line":11})).await;
    assert!(implementation.contains("src/lib.rs:13:"), "{implementation}");
    let ty = peer.call(json!({"action":"type_definition","file":"src/lib.rs","symbol":"item","line":14})).await;
    assert!(ty.contains("src/lib.rs:12:"), "{ty}");
    let actions = peer.call(json!({"action":"code_actions","file":"src/lib.rs","line":12,"symbol":"Counter"})).await;
    assert!(actions.contains("code action(s)") && actions.contains("impl"), "{actions}");
    let preview = peer.call(json!({"action":"rename_file","file":"src/calls.rs","new_name":"src/sites.rs","apply":false})).await;
    assert!(preview.contains("Rename preview:") && preview.contains("src/sites.rs") && !preview.contains("Server notes:"), "{preview}");
    assert!(!root.join("src/sites.rs").exists());
    assert_eq!(fs::read_to_string(root.join("src/lib.rs")).unwrap(), LIB);
    for (from, to, author, reader) in [("value", "renamed", writer, peer), ("renamed", "value", peer, writer)] {
        let edit = author.call(json!({"action":"rename", "file":"src/lib.rs", "line":3, "symbol":from, "new_name":to, "apply":true})).await;
        assert_eq!(fs::read_to_string(root.join("src/lib.rs")).unwrap(), LIB.replace("value", to), "{edit}");
        assert_eq!(fs::read_to_string(root.join("src/calls.rs")).unwrap(), CALLS.replace("value", to), "{edit}");
        let def = reader.call(json!({"action":"definition", "file":"src/calls.rs", "line":2, "symbol":to})).await;
        assert!(def.contains("src/lib.rs:3:8"), "{def}");
    }
    let file = root.join("src/calls.rs");
    fs::write(&file, format!("{CALLS}\npub fn broken() {{ let _x = ; }}\n")).unwrap();
    let diagnostics = json!({"action":"diagnostics", "file":"src/calls.rs"});
    let broken = peer.call(diagnostics.clone()).await;
    assert!(broken.contains("error(s)") && broken.contains("expected"), "{broken}");
    fs::write(file, CALLS).unwrap();
    let clean = peer.call(diagnostics).await;
    assert!(clean.trim() == "OK" || clean.contains("no issues"), "{clean}");
    let reload = writer.call(json!({"action":"reload", "file":"src/lib.rs"})).await;
    assert!(reload.contains("Reloaded") || reload.contains("Restarted"), "{reload}");
}

async fn exited(pid: u32) {
    let path = PathBuf::from(format!("/proc/{pid}"));
    timeout(Duration::from_secs(12), async {
        while path.exists() { sleep(Duration::from_millis(50)).await; }
    }).await.unwrap_or_else(|_| panic!("pid {pid} still alive"));
}

async fn exercise(d: &Path) {
    // Account for the actual daemon leaves rather than the test runner's parent cgroup.
    let protection = omgui_util::workload::init();
    println!("fixture workload protection: {protection:?}");
    let (root, other) = worktrees(d).await;
    let store = Store::new(d.join("journals"), JournalOptions::default()).unwrap();
    let library = Arc::new(Library::new(store, NodeKey([1; 32]), Arc::new(Local)));
    let app = Application::new(library, d.join("app"), "live-lsp".into());
    let adapter = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build())
        .with_delegation_access(&AccessLevel::ALL).holding();
    let target: Arc<dyn Adapter> = Arc::new(adapter.clone());
    app.register_adapter(target.clone(), &["yolo"]);
    app.set_delegation_target(&target, "omp", true, which("omp"));
    app.config().edit(|config| config.harness.approval_modes.insert("omp".into(),
        ApprovalPreference { mode: "yolo".into(), selection: "test".into() })).unwrap();
    let executable = d.join("rust-analyzer");
    let digest: String = Sha256::digest(fs::read(&executable).unwrap()).iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(app.rust_sharing_status()["state"], "off");
    app.trust_rust_analyzer(&root, &executable, &digest).unwrap();
    app.trust_rust_analyzer(&other, &executable, &digest).unwrap();
    assert_eq!(app.rust_sharing_status()["state"], "ready");
    app.ensure_interop_host().await.unwrap();
    let start = |n| Agent::start(&app, &adapter, if n < 5 { &root } else { &other }, n, n >= 5);
    let mut agents = vec![start(0).await, start(1).await];
    concurrent(&agents, 1).await;
    let status = app.rust_sharing_status();
    assert_eq!(status["state"], "active");
    assert_eq!(status["servers"], 1);
    assert_eq!(status["consumers"], 2);
    agents.extend(join_all((2..5).map(start)).await);
    concurrent(&agents, 1).await;
    edit_and_navigate(&root, &agents[0], &agents[1]).await;
    for agent in agents.drain(3..) {
        app.close(&agent.id, false).await.unwrap();
        let pid = agent.pid;
        drop(agent);
        exited(pid).await;
    }
    concurrent(&agents, 1).await;
    agents.extend(join_all((5..7).map(start)).await);
    concurrent(&agents, 2).await;
    crash_and_recover(&root, &agents).await;
    let mut owned: Vec<_> = agents.iter().map(|a| a.pid).collect();
    for (pid, daemon) in launches() { owned.extend([pid, daemon]); }
    app.shutdown().await.unwrap();
    drop(agents);
    join_all(owned.into_iter().map(exited)).await;
    assert_eq!(launches().len(), 3, "shutdown spawned an analyzer");
    omgui_util::workload::shutdown();
}

async fn crash_and_recover(root: &Path, agents: &[Agent]) {
    let before = launches();
    let (pid, _) = before[0];
    // Only signal the process recorded by this private wrapper, still in this fixture.
    assert_eq!(fs::read_link(format!("/proc/{pid}/cwd")).unwrap(), root);
    assert!(Command::new("kill").arg("-KILL").arg(pid.to_string()).status().await.unwrap().success());
    exited(pid).await;
    // The independent worktree must stay usable, even before recovery.
    agents[3].references(true).await;
    let started = Instant::now();
    join_all(agents[..3].iter().enumerate().map(|(i, agent)| agent.references(i == 1))).await;
    let after = launches();
    assert_eq!(after.len(), 3, "expected one coordinated restart: {after:?}");
    assert_eq!(fs::read_link(format!("/proc/{}/cwd", after[2].0)).unwrap(), root);
    println!("recovered three clients in {:?}", started.elapsed());
    for &(pid, daemon) in &after[1..] { report(pid, daemon); }
}
