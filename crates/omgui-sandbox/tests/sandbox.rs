use async_trait::async_trait;
use omgui_harness_runtime::{Adapter, HarnessSession, SessionConfig};
use omgui_harness_api::{Answer, Capabilities, Prompt, SessionState};
use omgui_tools_api::{CallCtx, ToolSpec};
use omgui_tools::call;
use omgui_bus::{Authorize, Persist, SessionId, SessionWriter, WriterConfig};
use omgui_bus_api::NodeKey;
use omgui_core_api::{Dom, Draft, ElementKind, Patch, PatchSink, SessionMode, Value, attr};
use omgui_core_api::NodeId;
use omgui_sandbox::isolation::{apply_patch, patch_files};
use omgui_sandbox::proto::ExecRequest;
use omgui_sandbox::{Admission, Approvals, Channel, Machine, OpenJournal, PeerLink, Sandbox, SandboxEvent, SandboxKind, SandboxService, SandboxSpec, SandboxTaskResult, StubClient};
use omgui_util_api::error::{Errc, Result};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::Notify;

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

struct NoPersist;
impl Persist for NoPersist {
    fn append(&mut self, _: &Patch) -> Result<()> { Ok(()) }
}

struct AllowAll;
impl Authorize for AllowAll {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> { Ok(()) }
}

fn service() -> SandboxService {
    let journal: OpenJournal = Arc::new(|id: &str| -> omgui_util_api::error::Result<Arc<SessionWriter>> {
        let key = NodeKey([1; 32]);
        Ok(Arc::new(SessionWriter::new(WriterConfig { session: SessionId::new(id), owner: key, local: key, dom: Dom::new(), persist: Box::new(NoPersist), authorize: Arc::new(AllowAll) })))
    });
    SandboxService::new(omgui_settings::app::default_sandbox(), journal).with_stub(Some(stub()))
}

fn peer_service() -> SandboxService {
    let link = Arc::new(PeerLink {
        peers: Box::new(|| Some(vec![("peer-key".to_owned(), Some("test peer".to_owned()))])),
        open: Box::new(move |_: String| -> Pin<Box<dyn Future<Output = Result<Channel>> + Send>> {
            let stub = stub();
            Box::pin(async move {
                let (host, remote) = tokio::io::duplex(64 << 10);
                let (host_read, host_write) = tokio::io::split(host);
                let (remote_read, remote_write) = tokio::io::split(remote);
                let peer = Channel { reader: Box::new(remote_read), writer: Box::new(remote_write) };
                tokio::spawn(async move { let _ = omgui_sandbox::serve_stub(peer, &stub).await; });
                Ok(Channel { reader: Box::new(host_read), writer: Box::new(host_write) })
            })
        }),
    });
    service().with_peers(link)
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
struct Scripted {
    calls: Calls,
    asks: bool,
    check: Option<fn(&SessionConfig)>,
    log: Arc<Mutex<Vec<String>>>,
    without_sandbox: bool,
    hang: bool,
    started: Arc<Notify>,
    called: Arc<Notify>,
    closed: Arc<Notify>,
    edit: Option<(PathBuf, &'static str)>,
}

struct Session {
    tools: Vec<ToolSpec>,
    id: String,
    sink: Arc<dyn PatchSink>,
    calls: Calls,
    asks: bool,
    hang: bool,
    answered: Notify,
    called: Arc<Notify>,
    closed: Arc<Notify>,
    log: Arc<Mutex<Vec<String>>>,
    edit: Option<(PathBuf, &'static str)>,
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
        let (hang, called, closed) = (self.hang, Arc::clone(&self.called), Arc::clone(&self.closed));
        let edit = self.edit.clone();
        self.started.notify_one();
        Ok(Box::new(Session { tools: config.host_tools, id: config.session_id, sink, calls, asks, hang, answered: Notify::new(), called, closed, log, edit }))
    }
    async fn resume(&self, _: SessionConfig, _: &Dom, _: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        Err(omgui_util_api::error::err(Errc::Unsupported, "unexpected resume"))
    }
}

#[async_trait]
impl HarnessSession for Session {
    async fn send(&self, _: Prompt) -> Result<()> {
        if !self.asks {
            self.call().await?;
            self.called.notify_one();
            if let Some((path, content)) = &self.edit {
                std::fs::write(path, content)?;
            }
            return Ok(());
        }
        let session_attrs = [(attr::ID, Value::Str(self.id.clone())), (attr::HARNESS, Value::Str("scripted".into())), (attr::NODE, Value::Str("host".into())), (attr::CREATED, Value::Int(0))];
        let session = self.sink.commit(Draft::insert(omgui_core_api::DOCUMENT, ElementKind::Session, session_attrs, "")).unwrap();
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
        if self.hang { std::future::pending::<()>().await; }
        if self.asks {
            self.answered.notified().await;
            self.call().await?;
            self.called.notify_one();
        }
        Ok(())
    }
    async fn shutdown(&self) -> Result<()> {
        self.closed.notify_one();
        Ok(())
    }
}

async fn connect(root: &Path) -> (StubClient, Sandbox) {
    let spec = SandboxSpec { name: "protocol-test".into(), workspace: root.into(), env: Vec::new(), options: Default::default() };
    let machine = Machine { config: omgui_settings::app::default_sandbox(), stub: Some(stub()), peers: None };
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
        check: Some(Arc::new(|ctx: &omgui_tools_api::CallCtx| {
            if ctx.session_id == "parent" { Ok(()) } else { Err(omgui_util_api::error::err(Errc::PermissionDenied, "the caller is not admitted")) }
        })),
        cancel: None,
    };
    let spec = service.host_tool_admitted(Arc::new(Scripted::default()), &template, admission).expect("the local provider is offered");
    assert!(spec.input_schema["properties"].get("options").is_none(), "a locked tool advertises no options");

    let denied = (spec.run)(CallCtx { session_id: "delegate".into(), ..Default::default() }, serde_json::json!({"task": "x", "kind": "local"}))
        .await.unwrap_err();
    assert_eq!((denied.code, denied.message.as_str()), (Errc::PermissionDenied, "the caller is not admitted"));
    assert!(events.try_recv().is_err(), "a denied caller starts nothing and emits no run");
    assert_eq!(seen.load(Ordering::Relaxed), 0, "a denied caller never reaches the run lifecycle");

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
    let adapter = Arc::new(Scripted { hang: true, ..Scripted::default() });
    let (started, closed) = (Arc::clone(&adapter.started), Arc::clone(&adapter.closed));
    let template = SessionConfig { session_id: "parent".into(), node: "host".into(), cwd: repo.path().into(), ..SessionConfig::default() };
    let (cancel, trigger) = omgui_sandbox::Cancel::pair();
    let admission = Admission {
        kinds: Some(vec![SandboxKind::Local]), lock_options: true, approvals: Approvals::Deny, check: None, cancel: Some(cancel),
    };
    let spec = service.host_tool_admitted(adapter, &template, admission).expect("the local provider is offered");
    let args = serde_json::json!({"task": "keep working", "kind": "local"});
    let run = tokio::spawn(async move {
        call(std::slice::from_ref(&spec), CallCtx { session_id: "parent".into(), ..Default::default() }, "sandbox_task", args).await
    });
    assert!(matches!(tokio::time::timeout(std::time::Duration::from_secs(30), events.recv()).await.unwrap().unwrap(), SandboxEvent::Started(_)));
    tokio::time::timeout(std::time::Duration::from_secs(30), started.notified()).await.expect("the worker session starts");

    trigger.cancel();

    let error = tokio::time::timeout(std::time::Duration::from_secs(30), run).await.expect("the cancelled run ends").unwrap().unwrap_err();
    assert_eq!(error.code, Errc::Cancelled, "{}", error.message);
    tokio::time::timeout(std::time::Duration::from_secs(5), closed.notified()).await.expect("the worker session shut down before the call returned");
    let event = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv()).await.unwrap().unwrap();
    assert!(matches!(event, SandboxEvent::Failed { .. }), "a cancelled run reports failure, not a finished patch: {event:?}");
    assert_eq!(std::fs::read_to_string(repo.path().join("tracked.txt")).unwrap(), "original\n", "the cancelled run changed the workspace");
    let worktrees = std::process::Command::new("git").args(["worktree", "list"]).current_dir(repo.path()).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&worktrees.stdout).lines().count(), 1, "the isolated checkout is removed");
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
    let args = serde_json::json!({"task": "Write the notes", "kind": "local", "isolation": false});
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
    assert!(error.message.contains("isolation") && error.message.contains("false"), "{error}");
    assert!(matches!(events.recv().await.unwrap(), SandboxEvent::Started(_)));
    assert!(matches!(events.recv().await.unwrap(), SandboxEvent::Failed { error: reported, .. } if error.message.contains(&reported)));
    let error = (spec.run)(ctx, serde_json::json!({"task": "x", "kind": "firecracker"})).await.unwrap_err();
    assert!(error.message.contains("firecracker"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn omitted_isolation_uses_a_git_checkout_and_preserves_existing_edits() {
    let repo = repository();
    std::fs::write(repo.path().join("tracked.txt"), "host draft\n").unwrap();
    std::fs::write(repo.path().join("draft.txt"), "untracked host\n").unwrap();
    let service = service();
    let mut events = service.subscribe();
    let adapter = Arc::new(Scripted {
        calls: &[
            ("sandbox_read", r#"{"path":"tracked.txt"}"#),
            ("sandbox_read", r#"{"path":"draft.txt"}"#),
            ("sandbox_write", r#"{"path":"tracked.txt","content":"worker edit\n"}"#),
            ("sandbox_write", r#"{"path":"new.txt","content":"worker file\n"}"#),
        ],
        ..Scripted::default()
    });
    let log = Arc::clone(&adapter.log);
    let template = SessionConfig { session_id: "parent".into(), node: "host".into(), cwd: repo.path().into(), ..SessionConfig::default() };
    let spec = service.host_tool(adapter, &template).unwrap();
    assert_eq!(spec.input_schema["properties"]["isolation"]["default"], true);
    let args = serde_json::json!({"task": "Edit the notes", "kind": "local"});
    let answer = tokio::time::timeout(std::time::Duration::from_secs(30),
        call(std::slice::from_ref(&spec), CallCtx { session_id: "parent".into(), ..Default::default() }, "sandbox_task", args))
        .await.expect("the worker doesn't wait on nobody").unwrap();
    let result: SandboxTaskResult = serde_json::from_str(&answer.joined_text()).unwrap();
    let log = log.lock().unwrap().clone();
    assert_eq!(log[0], "host draft\n");
    assert_eq!(log[1], "untracked host\n");
    let patch = result.patch.expect("omitted isolation returns a patch");
    assert!(patch.contains("-host draft") && patch.contains("+worker edit") && patch.contains("+worker file"), "{patch}");
    assert!(!patch.contains("draft.txt"), "{patch}");
    assert_eq!(std::fs::read_to_string(repo.path().join("tracked.txt")).unwrap(), "host draft\n");
    assert_eq!(std::fs::read_to_string(repo.path().join("draft.txt")).unwrap(), "untracked host\n");
    assert!(!repo.path().join("new.txt").exists());
    let SandboxEvent::Started(run) = events.recv().await.unwrap() else { panic!("a start first") };
    assert!(run.isolated);
    let SandboxEvent::Finished { patch: Some(sent), .. } = events.recv().await.unwrap() else { panic!("the finish with its patch") };
    assert_eq!(sent, patch);
}

#[tokio::test(flavor = "multi_thread")]
async fn explicit_direct_writes_change_git_and_non_git_workspaces_without_a_patch() {
    let repo = repository();
    let service = service();
    let adapter = Arc::new(Scripted {
        calls: &[("sandbox_write", r#"{"path":"tracked.txt","content":"direct\n"}"#)],
        ..Scripted::default()
    });
    let template = SessionConfig { session_id: "parent".into(), node: "host".into(), cwd: repo.path().into(), ..SessionConfig::default() };
    let spec = service.host_tool(adapter, &template).unwrap();
    let answer = tokio::time::timeout(std::time::Duration::from_secs(30),
        call(std::slice::from_ref(&spec), CallCtx { session_id: "parent".into(), ..Default::default() }, "sandbox_task",
            serde_json::json!({"task": "Direct", "kind": "local", "isolation": false})))
        .await.expect("the worker doesn't wait on nobody").unwrap();
    let result: SandboxTaskResult = serde_json::from_str(&answer.joined_text()).unwrap();
    assert!(result.patch.is_none());
    assert_eq!(std::fs::read_to_string(repo.path().join("tracked.txt")).unwrap().replace("\r\n", "\n"), "direct\n");

    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("existing.txt"), "keep\n").unwrap();
    let adapter = Arc::new(Scripted {
        calls: &[
            ("sandbox_read", r#"{"path":"existing.txt"}"#),
            ("sandbox_write", r#"{"path":"new.txt","content":"new\n"}"#),
        ],
        ..Scripted::default()
    });
    let log = Arc::clone(&adapter.log);
    let template = SessionConfig { session_id: "parent".into(), node: "host".into(), cwd: workspace.path().into(), ..SessionConfig::default() };
    let spec = service.host_tool(adapter, &template).unwrap();
    let answer = tokio::time::timeout(std::time::Duration::from_secs(30),
        call(std::slice::from_ref(&spec), CallCtx { session_id: "parent".into(), ..Default::default() }, "sandbox_task",
            serde_json::json!({"task": "Direct plain", "kind": "local", "isolation": false})))
        .await.expect("the worker doesn't wait on nobody").unwrap();
    let result: SandboxTaskResult = serde_json::from_str(&answer.joined_text()).unwrap();
    assert!(result.patch.is_none());
    assert_eq!(log.lock().unwrap()[0], "keep\n");
    assert_eq!(std::fs::read_to_string(workspace.path().join("existing.txt")).unwrap(), "keep\n");
    assert_eq!(std::fs::read_to_string(workspace.path().join("new.txt")).unwrap().replace("\r\n", "\n"), "new\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn omitted_isolation_refuses_non_git_workspaces_without_writing() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("kept.txt"), "kept\n").unwrap();
    for args in [
        serde_json::json!({"task": "x", "kind": "local"}),
        serde_json::json!({"task": "x", "kind": "local", "isolation": true}),
    ] {
        let service = service();
        let mut events = service.subscribe();
        let adapter = Arc::new(Scripted {
            calls: &[("sandbox_write", r#"{"path":"kept.txt","content":"changed\n"}"#)],
            ..Scripted::default()
        });
        let log = Arc::clone(&adapter.log);
        let template = SessionConfig { session_id: "parent".into(), node: "host".into(), cwd: workspace.path().into(), ..SessionConfig::default() };
        let spec = service.host_tool(adapter, &template).unwrap();
        let error = call(std::slice::from_ref(&spec), CallCtx { session_id: "parent".into(), ..Default::default() }, "sandbox_task", args)
            .await.unwrap_err();
        assert_eq!(error.code, Errc::Unsupported);
        assert!(error.message.contains("isolation") && error.message.contains("false") && error.message.contains("OS containment"), "{}", error.message);
        assert!(log.lock().unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(workspace.path().join("kept.txt")).unwrap(), "kept\n");
        assert!(matches!(events.recv().await.unwrap(), SandboxEvent::Started(run) if run.isolated));
        assert!(matches!(events.recv().await.unwrap(), SandboxEvent::Failed { .. }));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn copied_sandboxes_copy_back_only_explicit_direct_changes() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("kept.txt"), "host\n").unwrap();
    let service = peer_service();
    let adapter = Arc::new(Scripted {
        calls: &[
            ("sandbox_read", r#"{"path":"kept.txt"}"#),
            ("sandbox_write", r#"{"path":"new.txt","content":"from peer\n"}"#),
        ],
        ..Scripted::default()
    });
    let log = Arc::clone(&adapter.log);
    let template = SessionConfig { session_id: "parent".into(), node: "host".into(), cwd: workspace.path().into(), ..SessionConfig::default() };
    let spec = service.host_tool(adapter, &template).unwrap();
    let answer = tokio::time::timeout(std::time::Duration::from_secs(30),
        call(std::slice::from_ref(&spec), CallCtx { session_id: "parent".into(), ..Default::default() }, "sandbox_task",
            serde_json::json!({"task": "Copy back", "kind": "peer", "isolation": false, "options": {"peer": "peer-key"}})))
        .await.expect("the worker doesn't wait on nobody").unwrap();
    let result: SandboxTaskResult = serde_json::from_str(&answer.joined_text()).unwrap();
    assert!(result.patch.is_none());
    assert_eq!(log.lock().unwrap()[0], "host\n");
    assert_eq!(std::fs::read_to_string(workspace.path().join("kept.txt")).unwrap(), "host\n");
    assert_eq!(std::fs::read_to_string(workspace.path().join("new.txt")).unwrap().replace("\r\n", "\n"), "from peer\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn copied_sandboxes_refuse_partial_copy_back_on_host_edits() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("tracked.txt"), "original\n").unwrap();
    let service = peer_service();
    let adapter = Arc::new(Scripted {
        calls: &[
            ("sandbox_write", r#"{"path":"tracked.txt","content":"sandbox\n"}"#),
            ("sandbox_write", r#"{"path":"other.txt","content":"other\n"}"#),
        ],
        edit: Some((workspace.path().join("tracked.txt"), "host edit\n")),
        ..Scripted::default()
    });
    let template = SessionConfig { session_id: "parent".into(), node: "host".into(), cwd: workspace.path().into(), ..SessionConfig::default() };
    let spec = service.host_tool(adapter, &template).unwrap();
    let error = tokio::time::timeout(std::time::Duration::from_secs(30),
        call(std::slice::from_ref(&spec), CallCtx { session_id: "parent".into(), ..Default::default() }, "sandbox_task",
            serde_json::json!({"task": "Conflict", "kind": "peer", "isolation": false, "options": {"peer": "peer-key"}})))
        .await.expect("the worker doesn't wait on nobody").unwrap_err();
    assert_eq!(error.code, Errc::Conflict, "{}", error.message);
    assert!(error.message.contains("tracked.txt changed on this machine during the run"), "{}", error.message);
    assert_eq!(std::fs::read_to_string(workspace.path().join("tracked.txt")).unwrap(), "host edit\n");
    assert!(!workspace.path().join("other.txt").exists(), "copy-back must not apply other files after a conflict");
}

#[tokio::test(flavor = "multi_thread")]
async fn cancellation_does_not_copy_back_a_copied_workspace() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("kept.txt"), "host\n").unwrap();
    let service = peer_service();
    let mut events = service.subscribe();
    let adapter = Arc::new(Scripted {
        calls: &[("sandbox_write", r#"{"path":"guest.txt","content":"guest\n"}"#)],
        hang: true,
        ..Scripted::default()
    });
    let (called, closed) = (Arc::clone(&adapter.called), Arc::clone(&adapter.closed));
    let template = SessionConfig { session_id: "parent".into(), node: "host".into(), cwd: workspace.path().into(), ..SessionConfig::default() };
    let (cancel, trigger) = omgui_sandbox::Cancel::pair();
    let admission = Admission {
        kinds: Some(vec![SandboxKind::Peer]), lock_options: false, approvals: Approvals::Deny, check: None, cancel: Some(cancel),
    };
    let spec = service.host_tool_admitted(adapter, &template, admission).unwrap();
    let args = serde_json::json!({"task": "Cancel", "kind": "peer", "isolation": false, "options": {"peer": "peer-key"}});
    let run = tokio::spawn(async move {
        call(std::slice::from_ref(&spec), CallCtx { session_id: "parent".into(), ..Default::default() }, "sandbox_task", args).await
    });
    assert!(matches!(tokio::time::timeout(std::time::Duration::from_secs(30), events.recv()).await.unwrap().unwrap(), SandboxEvent::Started(_)));
    tokio::time::timeout(std::time::Duration::from_secs(30), called.notified()).await.expect("the guest write finished");
    trigger.cancel();
    let error = tokio::time::timeout(std::time::Duration::from_secs(30), run).await.expect("the cancelled run ends").unwrap().unwrap_err();
    assert_eq!(error.code, Errc::Cancelled, "{}", error.message);
    tokio::time::timeout(std::time::Duration::from_secs(5), closed.notified()).await.expect("the worker session shut down before the call returned");
    assert!(!workspace.path().join("guest.txt").exists(), "a cancelled run must not copy back");
    assert_eq!(std::fs::read_to_string(workspace.path().join("kept.txt")).unwrap(), "host\n");
    let event = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv()).await.unwrap().unwrap();
    assert!(matches!(event, SandboxEvent::Failed { .. }), "a cancelled run reports failure, not a finished patch: {event:?}");
}
