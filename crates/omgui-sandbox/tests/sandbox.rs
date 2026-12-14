use async_trait::async_trait;
use omgui_contracts_harness::{Adapter, Answer, Capabilities, HarnessSession, Prompt, SessionConfig, SessionState};
use omgui_contracts_base::tools::{CallCtx, ToolSpec, call};
use omgui_bus::{Authorize, NodeKey, Persist, SessionId, SessionWriter, WriterConfig};
use omgui_core::{Dom, Draft, ElementKind, NodeId, Patch, PatchSink, SessionMode, Value, attr};
use omgui_sandbox::isolation::{apply_patch, patch_files};
use omgui_sandbox::proto::ExecRequest;
use omgui_sandbox::{Admission, Approvals, Machine, OpenJournal, Sandbox, SandboxEvent, SandboxKind, SandboxService, SandboxSpec, SandboxTaskResult, StubClient};
use omgui_util::error::{Errc, Error, Result};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

/// `OMGUI_SANDBOX_STUB`, else the stub cargo builds for this workspace.
static STUB: LazyLock<PathBuf> = LazyLock::new(|| {
    if let Some(stub) = std::env::var_os("OMGUI_SANDBOX_STUB") { return PathBuf::from(stub); }
    let output = std::process::Command::new(env!("CARGO"))
        .args(["build", "--quiet", "-p", "omgui-sandbox-stub", "--message-format=json"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stderr(std::process::Stdio::inherit())
        .output()
        .unwrap();
    assert!(output.status.success(), "building the stub");
    output.stdout.split(|byte| *byte == b'\n').filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
        .find_map(|message| {
            (message["reason"] == "compiler-artifact" && message["target"]["name"] == "omgui-sandbox-stub")
                .then(|| message["executable"].as_str().map(PathBuf::from)).flatten()
        })
        .expect("cargo reports the stub executable")
});

fn stub() -> PathBuf { STUB.clone() }

#[cfg(unix)]
const BUSY_LOOP: &str = "while :; do :; done";
#[cfg(windows)]
const BUSY_LOOP: &str = "ping -n 60 127.0.0.1 > nul";

#[cfg(unix)]
fn stdout_stderr_exit_7() -> ExecRequest {
    ExecRequest::shell("printf \"$1\"; printf err >&2; exit 7", &["out"])
}

#[cfg(windows)]
fn stdout_stderr_exit_7() -> ExecRequest {
    ExecRequest::shell("<nul set /p =out& <nul 1>&2 set /p =err& exit 7", &[])
}

#[cfg(unix)]
const CHANGE_FILES: &str = "rm gone.txt && mkdir new && echo new > new/file";
#[cfg(windows)]
const CHANGE_FILES: &str = r"del gone.txt && mkdir new && echo new> new\file";

#[cfg(unix)]
const PRINT_HOST_KEY: &str = r#"{"command":"printf '%s' \"${HOST_API_KEY-unset}\""}"#;
#[cfg(windows)]
const PRINT_HOST_KEY: &str = r#"{"command":"if defined HOST_API_KEY (echo %HOST_API_KEY%) else (echo unset)"}"#;

#[cfg(unix)]
const OVERWRITE_TRACKED: &str = r#"{"command":"printf 'changed\\n' > tracked.txt"}"#;
#[cfg(windows)]
const OVERWRITE_TRACKED: &str = r#"{"command":"echo changed> tracked.txt"}"#;

#[cfg(unix)]
const MUTATE_AND_REPORT_CHECKOUT: &str = r#"{"command":"printf 'changed\\n' > tracked.txt && pwd -P"}"#;
#[cfg(windows)]
const MUTATE_AND_REPORT_CHECKOUT: &str = r#"{"command":"echo changed> tracked.txt&& cd"}"#;

struct NoPersist;
impl Persist for NoPersist {
    fn append(&mut self, _: &Patch) -> Result<()> { Ok(()) }
}

struct AllowAll;
impl Authorize for AllowAll {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> { Ok(()) }
}

fn service() -> SandboxService {
    let journal: OpenJournal = Arc::new(|id: &str| -> omgui_util::error::Result<Arc<SessionWriter>> {
        let key = NodeKey([1; 32]);
        Ok(Arc::new(SessionWriter::new(WriterConfig { session: SessionId::new(id), owner: key, local: key, dom: Dom::new(), persist: Box::new(NoPersist), authorize: Arc::new(AllowAll) })))
    });
    SandboxService::new(omgui_settings::app::SandboxSettings::default(), journal).with_stub(Some(stub()))
}

fn git(dir: &Path, args: &[&str]) {
    let status = std::process::Command::new("git").args(args).current_dir(dir).status().unwrap();
    assert!(status.success(), "git {args:?}");
}

fn repository() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    std::fs::write(dir.path().join("tracked.txt"), "original\n").unwrap();
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["-c", "user.name=Test", "-c", "user.email=t@example.org", "commit", "-qm", "baseline"]);
    dir
}

type Calls = &'static [(&'static str, &'static str)];

#[derive(Default)]
struct CancellationBarriers {
    working: Notify,
    shutting_down: Notify,
    finish_shutdown: Notify,
    closed: AtomicBool,
}

#[derive(Default)]
struct Scripted {
    calls: Calls,
    asks: bool,
    check: Option<fn(&SessionConfig)>,
    log: Arc<Mutex<Vec<String>>>,
    /// Report no sandbox-only launch support, for the adapters that must be refused.
    without_sandbox: bool,
    cancellation: Option<Arc<CancellationBarriers>>,
}

struct Session {
    tools: Vec<ToolSpec>,
    id: String,
    sink: Arc<dyn PatchSink>,
    calls: Calls,
    asks: bool,
    answered: Notify,
    cancellation: Option<Arc<CancellationBarriers>>,
    log: Arc<Mutex<Vec<String>>>,
}

impl Session {
    async fn call(&self) -> Result<()> {
        for (tool, args) in self.calls {
            let output = call(&self.tools, CallCtx { session_id: self.id.clone(), ..Default::default() }, tool, serde_json::from_str(args)?).await?;
            self.log.lock().unwrap().push(output.joined_text());
        }
        Ok(())
    }
}

#[async_trait]
impl Adapter for Scripted {
    fn harness(&self) -> &'static str { "scripted" }
    fn capabilities(&self) -> Capabilities {
        let caps = Capabilities::builder();
        if self.without_sandbox { caps.build() } else { caps.host_tools().sandbox_only().build() }
    }
    async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        assert!(config.sandbox_only, "the worker's harness must launch sandbox-only");
        assert!(!config.host_tools.is_empty() && config.host_tools.iter().all(|tool| tool.name.starts_with("sandbox_") && tool.name != "sandbox_task"));
        self.check.inspect(|check| check(&config));
        let (calls, asks, log) = (self.calls, self.asks, Arc::clone(&self.log));
        Ok(Box::new(Session {
            tools: config.host_tools, id: config.session_id, sink, calls, asks, answered: Notify::new(),
            cancellation: self.cancellation.clone(), log,
        }))
    }
    async fn resume(&self, _: SessionConfig, _: &Dom, _: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        Err(Error::new(Errc::Unsupported, "unexpected resume"))
    }
}

#[async_trait]
impl HarnessSession for Session {
    async fn send(&self, _: Prompt) -> Result<()> {
        if !self.asks {
            return self.call().await;
        }
        let session_attrs = [(attr::ID, Value::Str(self.id.clone())), (attr::HARNESS, Value::Str("scripted".into())), (attr::NODE, Value::Str("host".into())), (attr::CREATED, Value::Int(0))];
        let session = self.sink.commit(Draft::insert(NodeId::DOCUMENT, ElementKind::Session, session_attrs, "")).unwrap();
        let attrs = [(attr::KIND, Value::Str("approval".into())), (attr::STATUS, Value::Str("waiting".into()))];
        self.sink.commit(Draft::insert(session.node, ElementKind::Decision, attrs, "Allow tool: sandbox_write")).unwrap();
        Ok(())
    }
    async fn interrupt(&self) -> Result<()> { Ok(()) }
    async fn answer(&self, _: NodeId, answer: Answer) -> Result<()> {
        self.log.lock().unwrap().push(format!("{} by {}", answer.values.join(","), answer.by));
        self.answered.notify_one();
        Ok(())
    }
    async fn set_mode(&self, _: SessionMode) -> Result<()> { Ok(()) }
    fn harness(&self) -> &'static str { "scripted" }
    fn state(&self) -> SessionState { SessionState::Idle }
    async fn wait_idle(&self) -> Result<()> {
        if let Some(barriers) = &self.cancellation {
            barriers.working.notify_one();
            return std::future::pending().await;
        }
        if self.asks {
            self.answered.notified().await;
            self.call().await?;
        }
        Ok(())
    }
    async fn shutdown(&self) -> Result<()> {
        if let Some(barriers) = &self.cancellation {
            barriers.shutting_down.notify_one();
            barriers.finish_shutdown.notified().await;
            barriers.closed.store(true, Ordering::Release);
        }
        Ok(())
    }
}

async fn connect(root: &Path) -> (StubClient, Sandbox) {
    let spec = SandboxSpec { name: "protocol-test".into(), workspace: root.into(), env: Vec::new(), options: Default::default() };
    let machine = Machine { stub: Some(stub()), ..Machine::default() };
    let mut sandbox = omgui_sandbox::start(&machine, SandboxKind::Local, spec).await.unwrap();
    let client = StubClient::connect(sandbox.channel.take().unwrap()).await.unwrap();
    (client, sandbox)
}

#[tokio::test]
async fn the_stub_streams_output_and_reports_the_exit_status() {
    let root = tempfile::tempdir().unwrap();
    let (client, sandbox) = connect(root.path()).await;
    let output = client.exec(stdout_stderr_exit_7()).await.unwrap();
    assert_eq!((output.stdout.as_slice(), output.stderr.as_slice(), output.status.code), (&b"out"[..], &b"err"[..], Some(7)));
    let error = client.run(ExecRequest { argv: vec!["missing-program".into()], ..ExecRequest::default() }).await.unwrap_err();
    assert!(error.to_string().contains("spawn"), "{error}");
    let output = client.exec(ExecRequest { timeout_ms: Some(30), ..ExecRequest::shell(BUSY_LOOP, &[]) }).await.unwrap();
    assert!(output.status.timed_out && !output.status.success());
    client.shutdown().await.unwrap();
    sandbox.stop().await.unwrap();
}

#[tokio::test]
async fn copied_workspaces_go_in_and_come_back_without_git_data() {
    let (workspace, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::create_dir_all(workspace.path().join(".git")).unwrap();
    std::fs::write(workspace.path().join("kept.txt"), "kept").unwrap();
    std::fs::write(workspace.path().join("gone.txt"), "gone").unwrap();
    let (client, sandbox) = connect(root.path()).await;
    let base = omgui_sandbox::copy_in(&client, workspace.path()).await.unwrap();
    assert!(!root.path().join(".git").exists() && root.path().join("kept.txt").exists());
    client.run(ExecRequest::shell(CHANGE_FILES, &[])).await.unwrap();
    omgui_sandbox::copy_out(&client, workspace.path(), &base).await.unwrap();
    let mut names: Vec<_> = std::fs::read_dir(workspace.path()).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    names.sort();
    assert_eq!(names, [".git", "kept.txt", "new"]);
    assert_eq!(std::fs::read_to_string(workspace.path().join("new/file")).unwrap().replace("\r\n", "\n"), "new\n");
    client.shutdown().await.unwrap();
    sandbox.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_isolated_run_keeps_secrets_on_the_host_and_returns_the_patch() {
    let repo = repository();
    let service = service();
    let mut events = service.subscribe();
    let mut template = SessionConfig { session_id: "parent".into(), node: "host".into(), cwd: repo.path().into(), ..SessionConfig::default() };
    template.env.insert("HOST_API_KEY".into(), "host-only-value".into());
    let adapter = Arc::new(Scripted {
        calls: &[
            ("sandbox_bash", PRINT_HOST_KEY),
            ("sandbox_write", r#"{"path":"notes/hello.txt","content":"from the sandbox\n"}"#),
            ("sandbox_bash", OVERWRITE_TRACKED),
            ("sandbox_list", r#"{"path":"notes"}"#),
            ("sandbox_read", r#"{"path":"notes/hello.txt","limit":4}"#),
        ],
        asks: true,
        check: Some(|config| {
            assert_eq!(config.env.get("HOST_API_KEY").map(String::as_str), Some("host-only-value"));
            assert!(config.mcp_servers.is_empty() && config.sandbox_only, "the worker's harness may load no host configuration");
            assert!(!config.cwd.join("tracked.txt").exists(), "the harness cwd shows the workspace");
        }),
        ..Scripted::default()
    });
    let log = Arc::clone(&adapter.log);
    let spec = service.host_tool(adapter, &template).expect("the local provider is available");
    assert_eq!(spec.name, "sandbox_task");
    let kinds = spec.input_schema["properties"]["kind"]["enum"].as_array().unwrap();
    assert!(kinds.contains(&"local".into()) && !kinds.contains(&"firecracker".into()), "{kinds:?}");

    let args = serde_json::json!({"task": "Write the notes", "kind": "local", "isolation": true});
    let run = call(std::slice::from_ref(&spec), CallCtx { session_id: "parent".into(), ..Default::default() }, "sandbox_task", args);
    let answer = tokio::time::timeout(std::time::Duration::from_secs(30), run).await.expect("the worker doesn't wait on nobody").unwrap();
    let result: SandboxTaskResult = serde_json::from_str(&answer.joined_text()).unwrap();
    let log = log.lock().unwrap().clone();
    assert_eq!(log[0], "allow_once by host", "the worker answers its one approval");
    assert!(log[1].contains("unset"), "the sandbox inherited the host environment: {}", log[1]);
    assert!(log[4].contains("hello.txt") && log[5] == "from" && log.len() == 6, "{log:?}");

    let patch = result.patch.expect("isolated runs return a patch");
    assert!(patch.contains("+from the sandbox") && patch.contains("-original") && patch.contains("+changed"), "{patch}");
    let files: Vec<_> = patch_files(&patch).into_iter().map(|file| file.path).collect();
    assert_eq!(files, ["notes/hello.txt", "tracked.txt"]);
    assert!(!repo.path().join("notes").exists());
    assert_eq!(std::fs::read_to_string(repo.path().join("tracked.txt")).unwrap(), "original\n");
    let worktrees = std::process::Command::new("git").args(["worktree", "list"]).current_dir(repo.path()).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&worktrees.stdout).lines().count(), 1, "the isolated worktree was removed");

    let SandboxEvent::Started(run) = events.recv().await.unwrap() else { panic!("a start first") };
    assert_eq!((run.parent.as_str(), run.kind, run.isolated, run.worker.as_str()), ("parent", SandboxKind::Local, true, result.session_id.as_str()));
    let SandboxEvent::Finished { run: finished, patch: Some(sent), .. } = events.recv().await.unwrap() else { panic!("the finish with its patch") };
    assert_eq!((finished, &sent), (run.run, &patch));

    apply_patch(repo.path(), patch.as_bytes()).unwrap();
    assert_eq!(std::fs::read_to_string(repo.path().join("notes/hello.txt")).unwrap().replace("\r\n", "\n"), "from the sandbox\n");
    assert_eq!(std::fs::read_to_string(repo.path().join("tracked.txt")).unwrap().replace("\r\n", "\n"), "changed\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_admitted_run_is_rechecked_before_any_provider_starts() {
    let repo = repository();
    // Reaching this provider would report a spawn error; the admission must answer first.
    let seen = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&seen);
    let service = service().with_stub(Some(std::env::temp_dir().join("omgui-missing-sandbox-stub")))
        .with_observer(Arc::new(move |_| { observed.fetch_add(1, Ordering::Relaxed); }));
    let mut events = service.subscribe();
    let template = SessionConfig { session_id: "parent".into(), cwd: repo.path().into(), ..SessionConfig::default() };
    let admission = Admission {
        kinds: Some(vec![SandboxKind::Local]),
        lock_options: true,
        approvals: Approvals::Deny,
        check: Some(Arc::new(|ctx: &omgui_sandbox::CallCtx| {
            if ctx.session_id == "parent" { Ok(()) } else { Err(Error::new(Errc::PermissionDenied, "the caller is not admitted")) }
        })),
        cancel: None,
    };
    let spec = service.host_tool_admitted(Arc::new(Scripted::default()), &template, admission).expect("the local provider is offered");
    assert!(spec.input_schema["properties"].get("options").is_none(), "a locked tool advertises no options");

    let denied = (spec.run)(CallCtx { session_id: "delegate".into(), ..Default::default() }, serde_json::json!({"task": "x", "kind": "local"}))
        .await.unwrap_err();
    assert_eq!((denied.code, denied.msg.as_str()), (Errc::PermissionDenied, "the caller is not admitted"));
    assert!(events.try_recv().is_err(), "a denied caller starts nothing and emits no run");
    assert_eq!(seen.load(Ordering::Relaxed), 0, "a denied caller never reaches the run lifecycle");

    // Options are refused, never narrowed into a privilege override.
    let refused = (spec.run)(CallCtx { session_id: "parent".into(), ..Default::default() },
        serde_json::json!({"task": "x", "kind": "local", "options": {"network": true}})).await.unwrap_err();
    assert_eq!(refused.code, Errc::PermissionDenied);
    assert!(events.try_recv().is_err(), "a refused option emits no run");
    assert_eq!(seen.load(Ordering::Relaxed), 0, "a refused option never reaches the run lifecycle");
}

#[tokio::test(flavor = "multi_thread")]
async fn cancellation_stops_the_worker_and_waits_for_its_teardown() {
    let repo = repository();
    let service = service();
    let mut events = service.subscribe();
    let barriers = Arc::new(CancellationBarriers::default());
    let adapter = Arc::new(Scripted {
        calls: &[("sandbox_bash", MUTATE_AND_REPORT_CHECKOUT)], cancellation: Some(barriers.clone()),
        ..Scripted::default()
    });
    let log = adapter.log.clone();
    let template = SessionConfig { session_id: "parent".into(), node: "host".into(), cwd: repo.path().into(), ..SessionConfig::default() };
    let (cancel, trigger) = omgui_sandbox::Cancel::pair();
    let admission = Admission {
        kinds: Some(vec![SandboxKind::Local]), lock_options: true, approvals: Approvals::Deny, check: None, cancel: Some(cancel),
    };
    let spec = service.host_tool_admitted(adapter, &template, admission).expect("the local provider is offered");
    let args = serde_json::json!({"task": "keep working", "kind": "local", "isolation": true});
    let ctx = CallCtx { session_id: "parent".into(), ..Default::default() };
    let run = call(std::slice::from_ref(&spec), ctx, "sandbox_task", args);
    tokio::pin!(run);

    tokio::time::timeout(Duration::from_secs(30), async {
        tokio::select! {
            biased;
            result = &mut run => panic!("the run returned before its worker was active: {result:?}"),
            () = barriers.working.notified() => {}
        }
        let SandboxEvent::Started(started) = events.try_recv().unwrap() else { panic!("the run did not report its start") };
        let checkout = {
            let log = log.lock().unwrap();
            let output = &log[0];
            assert!(output.starts_with("<stdout>") && output.ends_with("exit code: 0"), "{output}");
            std::fs::canonicalize(output.lines().nth(1).unwrap()).unwrap()
        };
        assert_ne!(checkout, std::fs::canonicalize(repo.path()).unwrap());
        assert_eq!(std::fs::read_to_string(checkout.join("tracked.txt")).unwrap().trim_end(), "changed");

        trigger.cancel();
        tokio::select! {
            biased;
            result = &mut run => panic!("the run returned with worker shutdown still blocked: {result:?}"),
            () = barriers.shutting_down.notified() => {}
        }
        assert!(matches!(events.try_recv(), Err(tokio::sync::broadcast::error::TryRecvError::Empty)));
        assert!(checkout.is_dir(), "the checkout was removed before worker shutdown");
        barriers.finish_shutdown.notify_one();

        let error = run.await.unwrap_err();
        assert_eq!(error.code, Errc::Cancelled, "{}", error.msg);
        assert!(barriers.closed.load(Ordering::Acquire), "worker shutdown must finish before the call returns");
        let event = events.try_recv().unwrap();
        assert!(matches!(event, SandboxEvent::Failed { run, .. } if run == started.run), "expected failure for the cancelled run: {event:?}");
        assert_eq!(std::fs::symlink_metadata(checkout).unwrap_err().kind(), std::io::ErrorKind::NotFound, "the isolated checkout must be removed before the call returns");
        assert_eq!(std::fs::read_to_string(repo.path().join("tracked.txt")).unwrap(), "original\n", "the cancelled run changed the workspace");
    }).await.expect("the cancelled sandbox run tears down");
}

#[tokio::test(flavor = "multi_thread")]
async fn denied_worker_approvals_are_refused_and_observed_natively() {
    let workspace = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let observed = Arc::clone(&seen);
    let service = service().with_observer(Arc::new(move |event: SandboxEvent| {
        observed.lock().unwrap().push(match event {
            SandboxEvent::Started(_) => "started",
            SandboxEvent::Finished { .. } => "finished",
            SandboxEvent::Failed { .. } => "failed",
        });
    }));
    let adapter = Arc::new(Scripted {
        asks: true,
        check: Some(|config| assert!(config.allowed_tools.is_empty() && config.session_events.is_none(), "an admitted worker inherits no exemptions or event sinks")),
        ..Scripted::default()
    });
    let log = Arc::clone(&adapter.log);
    let (events, _) = tokio::sync::mpsc::unbounded_channel();
    let template = SessionConfig {
        session_id: "parent".into(), node: "host".into(), cwd: workspace.path().into(),
        allowed_tools: vec!["Bash".into()], session_events: Some(events), ..SessionConfig::default()
    };
    let admission = Admission { kinds: Some(vec![SandboxKind::Local]), lock_options: true, approvals: Approvals::Deny, check: None, cancel: None };
    let spec = service.host_tool_admitted(adapter, &template, admission).unwrap();
    let args = serde_json::json!({"task": "Write the notes", "kind": "local"});
    let result = tokio::time::timeout(std::time::Duration::from_secs(30),
        call(std::slice::from_ref(&spec), CallCtx { session_id: "parent".into(), ..Default::default() }, "sandbox_task", args))
        .await.expect("the worker doesn't wait on nobody").unwrap();
    let _: SandboxTaskResult = serde_json::from_str(&result.joined_text()).unwrap();
    assert_eq!(log.lock().unwrap().clone(), ["deny by host"], "a worker approval is refused, never blanket-allowed");
    assert_eq!(seen.lock().unwrap().clone(), ["started", "finished"], "a native observer sees the run without a subscriber");
}

#[test]
fn an_adapter_without_verified_sandbox_launch_is_not_offered_a_worker() {
    let workspace = tempfile::tempdir().unwrap();
    let service = service();
    let template = SessionConfig { session_id: "parent".into(), cwd: workspace.path().into(), ..SessionConfig::default() };
    let admission = || Admission { kinds: Some(vec![SandboxKind::Local]), lock_options: true, approvals: Approvals::Deny, check: None, cancel: None };
    let unsupported = || Arc::new(Scripted { without_sandbox: true, ..Scripted::default() });
    assert!(service.host_tool(unsupported(), &template).is_none(), "a harness that can't launch sandbox-only must not be offered a worker");
    assert!(service.host_tool_admitted(unsupported(), &template, admission()).is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_run_is_reported() {
    let plain = tempfile::tempdir().unwrap();
    let service = service();
    let mut events = service.subscribe();
    let template = SessionConfig { session_id: "parent".into(), cwd: plain.path().into(), ..SessionConfig::default() };
    let spec = service.host_tool(Arc::new(Scripted::default()), &template).unwrap();
    let ctx = CallCtx { session_id: "parent".into(), ..Default::default() };
    let error = (spec.run)(ctx.clone(), serde_json::json!({"task": "x", "kind": "local", "isolation": true})).await.unwrap_err();
    assert!(error.msg.contains("isolation"), "{error}");
    assert!(matches!(events.recv().await.unwrap(), SandboxEvent::Started(_)));
    assert!(matches!(events.recv().await.unwrap(), SandboxEvent::Failed { error: reported, .. } if error.msg.contains(&reported)));
    let error = (spec.run)(ctx, serde_json::json!({"task": "x", "kind": "firecracker"})).await.unwrap_err();
    assert!(error.msg.contains("firecracker"), "{error}");
}
