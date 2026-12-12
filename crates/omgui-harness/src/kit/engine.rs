use super::ledger::{TurnLedger, insert_root};
use super::rpc::{self, Framing, Inbound, RpcError, StdioRpc, Writer};
use async_trait::async_trait;
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{Adapter, Answer, Availability, AvailabilityStatus, Capabilities, DeliveryError, HarnessModel, HarnessSession, LaunchReviewFile, ModelSelection, Prompt, SessionConfig, SessionState, refuse_sandbox_launch, unsupported};
use omgui_core::{Dom, DomWriter, ElementKind, MemorySink, NodeId, PatchSink, SessionMode, attr};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result, fail};
use omgui_util::workload::{Owner, track_tokio};
use serde_json::Value as Json;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::watch;

pub type Fut<'a, T, E = Error> = Pin<Box<dyn Future<Output = Result<T, E>> + Send + 'a>>;
pub type Reply = Pin<Box<dyn Future<Output = rpc::Result<Json>> + Send>>;

const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

pub enum Cmd {
    Interrupt,
    Answer(NodeId, Answer),
    SetModel(ModelSelection),
    SetEffort(String),
    SetMode(SessionMode),
    Compact(Option<String>),
    Models,
}

pub enum Start<'a> {
    Probe,
    New,
    Resume(&'a Dom),
    Fork(&'a Dom),
}

impl Start<'_> {
    pub fn native(&self) -> Option<&str> {
        match self {
            Start::Resume(dom) | Start::Fork(dom) => dom.root()?.str_attr(attr::NATIVE_ID),
            Start::Probe | Start::New => None,
        }
    }
}

pub enum Frame<'a> {
    Note(&'a str, &'a Json),
    Request(&'a Json, &'a str, &'a Json),
    Response(&'a str, &'a rpc::Result<Json>),
    Closed(bool),
}

pub enum Out {
    Frame(Json),
    Answer(Reply),
}

pub enum Probe {
    Version,
    Session,
    Handshake,
}

/// Per-launch safeguards for a harness that shares account state with other clients, such as Antigravity's
/// `agy-run` wrapper. Only the adapter that is built with a guard consults it, so other harnesses are unaffected.
#[async_trait]
pub trait LaunchGuard: Send + Sync + 'static {
    /// A guard for one child. The adapter keeps the prototype, so per-launch state (whether this child
    /// reached setup, whether its startup failure was already handled) never leaks into the next launch.
    fn child(&self) -> Arc<dyn LaunchGuard>;
    /// Refuse or delay this launch; called before the harness process is spawned.
    async fn before_launch(&self) -> Result<()>;
    /// Setup finished. Later stderr belongs to the session and must not write account state.
    fn started(&self) {}
    /// A JSON-RPC error response from the harness. This, not ordinary output, carries account and rate signals.
    fn rpc_error(&self, _error: &RpcError) {}
    /// The process exited. Only a guard that never saw `started` may read `stderr` here; a session's
    /// shutdown must not rescan old output.
    fn closed(&self, _status: Option<std::process::ExitStatus>, _stderr: &str) {}
}

pub struct Dialect<M: 'static> {
    pub harness: &'static str,
    pub framing: &'static dyn Framing,
    pub caps: fn(Option<&M>) -> Capabilities,
    pub launch: fn(&mut Command, &SessionConfig, &Start<'_>) -> Result<()>,
    pub setup: for<'a> fn(Engine<M>, &'a SessionConfig, &'a Start<'a>) -> Fut<'a, Option<String>>,
    pub decode: fn(&mut M, &DomWriter<'_>, Frame<'_>) -> Result<Vec<Out>>,
    pub prompt: fn(Engine<M>, Prompt) -> Fut<'static, (), DeliveryError>,
    pub command: fn(Engine<M>, Cmd) -> Fut<'static, Json>,
    pub approval_mode: fn(&M, bool) -> Option<String>,
    pub models: fn(Json) -> Result<Vec<HarnessModel>>,
    pub ledger: fn(&mut M) -> &mut TurnLedger<String>,
    pub quit: Option<fn() -> Json>,
    pub new_mapper: fn(NodeId, &SessionConfig) -> Result<M>,
    pub resume_mapper: fn(&Dom, &SessionConfig) -> Result<M>,
    pub import: Option<fn(&Path, &dyn PatchSink) -> Result<()>>,
    pub export: Option<fn(&Dom, &Path) -> Result<()>>,
    pub probe: Probe,
    /// Access ceilings the harness can enforce for a delegated child; empty means it can't be a delegation target.
    pub delegation_access: &'static [AccessLevel],
    pub interop_restriction: Option<&'static str>,
    /// Files a delegated launch must show the user first; see `Adapter::launch_review`.
    pub launch_review: fn(&Path) -> Result<Vec<LaunchReviewFile>>,
}

struct Shared<M: 'static> {
    dialect: &'static Dialect<M>,
    mapper: Mutex<M>,
    sink: Arc<dyn PatchSink>,
    state: watch::Sender<SessionState>,
    writer: OnceLock<Writer<&'static dyn Framing>>,
    next: AtomicU64,
    closing: AtomicBool,
    guard: Option<Arc<dyn LaunchGuard>>,
}

fn report(result: Result<()>, harness: &str) {
    if let Err(error) = result {
        tracing::error!(%error, harness, "harness frame handling failed");
    }
}

impl<M: Send + 'static> Shared<M> {
    fn with<T>(&self, f: impl FnOnce(&mut M, &DomWriter) -> Result<T>) -> Result<T> {
        let mut mapper = self.mapper.locked();
        let result = f(&mut mapper, &DomWriter::new(&*self.sink));
        self.state.send_replace((self.dialect.ledger)(&mut mapper).state());
        result
    }

    fn write(&self, frame: &Json) -> Result<()> {
        Ok(self.writer.get().ok_or_else(|| Error::new(Errc::Closed, "the session is closed"))?.send(frame)?)
    }

    fn inbound(&self, frame: Frame<'_>, raw: &Json) {
        let request = match frame {
            Frame::Request(id, method, _) => Some((id, method)),
            _ => None,
        };
        let outs = self.with(|m, w| (self.dialect.decode)(m, w, frame));
        let result = outs.and_then(|outs| outs.into_iter().try_for_each(|out| self.out(out, request)));
        let result = match result {
            Err(error) if matches!(error.code, Errc::Parse | Errc::Protocol) => {
                let refusal = Out::Answer(Box::pin(std::future::ready(Err(RpcError::Protocol(error.msg.clone())))));
                let answered = if request.is_some() { self.out(refusal, request) } else { Ok(()) };
                answered.and(self.keep(raw, &error))
            }
            other => other,
        };
        report(result, self.dialect.harness);
    }

    fn out(&self, out: Out, request: Option<(&Json, &str)>) -> Result<()> {
        let reply = match out {
            Out::Frame(frame) => return self.write(&frame),
            Out::Answer(reply) => reply,
        };
        let Some((id, method)) = request else {
            return fail(Errc::Internal, "an answer outside a request");
        };
        let (writer, id, method, framing) = (self.writer.get().cloned(), id.clone(), method.to_owned(), self.dialect.framing);
        tokio::spawn(async move {
            let frame = framing.response(id, &method, reply.await);
            if let Some(Err(error)) = writer.map(|writer| writer.send(&frame)) {
                tracing::warn!(%error, method, "couldn't answer the harness");
            }
        });
        Ok(())
    }

    fn keep(&self, frame: &Json, error: &Error) -> Result<()> {
        let kind = if error.code == Errc::Parse { "unparsed" } else { "untranslated" };
        let attrs = [(attr::HARNESS, self.dialect.harness), (attr::TYPE, kind), ("x-error", error.msg.as_str())];
        let ledger = self.dialect.ledger;
        self.with(|m, w| w.insert(ledger(m).session, ElementKind::Ext, attrs, frame.to_string()).map(drop))
    }

    fn close(&self) {
        let (ledger, closing) = (self.dialect.ledger, self.closing.load(Ordering::Relaxed));
        let result = self.with(|m, w| {
            if ledger(m).state() == SessionState::Closed {
                return Ok(());
            }
            let result = (self.dialect.decode)(m, w, Frame::Closed(closing)).map(drop);
            ledger(m).close();
            result
        });
        report(result, self.dialect.harness);
    }
}

#[async_trait]
impl<M: Send + 'static> Inbound for Shared<M> {
    async fn on_notification(&self, method: &str, frame: Json) {
        self.inbound(Frame::Note(method, &frame), &frame);
    }

    fn defers_requests(&self) -> bool {
        true
    }

    async fn on_deferred(&self, id: Json, method: &str, params: Json) {
        self.inbound(Frame::Request(&id, method, &params), &params);
    }

    async fn on_response(&self, id: &str, result: &rpc::Result<Json>) {
        if let (Some(guard), Err(error)) = (&self.guard, result) {
            guard.rpc_error(error);
        }
        self.inbound(Frame::Response(id, result), result.as_ref().unwrap_or(&Json::Null));
    }

    async fn on_closed(&self, status: Option<std::process::ExitStatus>, stderr: &str) {
        if let Some(guard) = &self.guard {
            guard.closed(status, stderr);
        }
        self.close();
    }
}

pub struct Engine<M: 'static> {
    shared: Arc<Shared<M>>,
    link: Arc<StdioRpc<&'static dyn Framing>>,
}

impl<M: 'static> Clone for Engine<M> {
    fn clone(&self) -> Self {
        Self { shared: self.shared.clone(), link: self.link.clone() }
    }
}

impl<M: Send + 'static> Engine<M> {
    pub async fn request(&self, method: &str, params: Json) -> Result<Json> {
        Ok(self.request_raw(method, params).await?)
    }

    pub(crate) async fn request_raw(&self, method: &str, params: Json) -> rpc::Result<Json> {
        self.link.request_as(Json::from(self.next_id()), method, params).await
    }

    pub fn send(&self, frame: &Json) -> Result<()> {
        self.shared.write(frame)
    }

    pub fn next_id(&self) -> u64 {
        self.shared.next.fetch_add(1, Ordering::Relaxed)
    }

    pub fn with<T>(&self, f: impl FnOnce(&mut M, &DomWriter) -> Result<T>) -> Result<T> {
        self.shared.with(f)
    }

    pub fn feed(&self, f: impl FnOnce(&mut M, &DomWriter) -> Result<Vec<Json>>) -> Result<()> {
        self.with(f)?.iter().try_for_each(|frame| self.send(frame))
    }

    async fn run(&self, cmd: Cmd) -> Result<Json> {
        (self.shared.dialect.command)(self.clone(), cmd).await
    }

    fn set_root(&self, name: &str, value: String) -> Result<()> {
        let ledger = self.shared.dialect.ledger;
        self.with(|m, w| w.set(ledger(m).session, name, value))
    }
}

#[async_trait]
impl<M: Send + 'static> HarnessSession for Engine<M> {
    async fn send(&self, prompt: Prompt) -> Result<()> {
        self.send_with_delivery(prompt).await.map_err(DeliveryError::into_error)
    }

    async fn send_with_delivery(&self, prompt: Prompt) -> Result<(), DeliveryError> {
        match self.state() {
            SessionState::Closed => return Err(DeliveryError::Rejected(Error::new(Errc::Closed, "the session is closed"))),
            SessionState::Idle => {}
            _ => return Err(DeliveryError::Rejected(Error::new(Errc::Busy, "a turn is already running"))),
        }
        (self.shared.dialect.prompt)(self.clone(), prompt).await
    }

    async fn interrupt(&self) -> Result<()> {
        if matches!(self.state(), SessionState::Running | SessionState::Waiting) {
            self.run(Cmd::Interrupt).await?;
        }
        Ok(())
    }

    async fn answer(&self, decision: NodeId, answer: Answer) -> Result<()> {
        self.run(Cmd::Answer(decision, answer)).await.map(drop)
    }

    async fn set_model(&self, selection: ModelSelection) -> Result<()> {
        let requested = selection.model.clone();
        let applied = self.run(Cmd::SetModel(selection)).await?;
        // A dialect that resolves the request (a name to its id) answers with the value it applied.
        self.set_root(attr::MODEL, applied.as_str().map_or(requested, str::to_owned))
    }

    async fn set_mode(&self, mode: SessionMode) -> Result<()> {
        self.run(Cmd::SetMode(mode)).await.map(drop)
    }

    async fn models(&self) -> Result<Vec<HarnessModel>> {
        (self.shared.dialect.models)(self.run(Cmd::Models).await?)
    }

    async fn set_effort(&self, effort: String) -> Result<()> {
        let applied = self.run(Cmd::SetEffort(effort.clone())).await?;
        self.set_root(attr::EFFORT, applied.as_str().map_or(effort, str::to_owned))
    }

    async fn compact(&self, instructions: Option<String>) -> Result<()> {
        self.run(Cmd::Compact(instructions)).await.map(drop)
    }

    fn harness(&self) -> &'static str {
        self.shared.dialect.harness
    }

    fn effective_approval_mode(&self) -> Option<String> {
        (self.shared.dialect.approval_mode)(&self.shared.mapper.locked(), false)
    }

    fn delegation_approval_mode(&self) -> Option<String> {
        (self.shared.dialect.approval_mode)(&self.shared.mapper.locked(), true)
    }

    fn state(&self) -> SessionState {
        *self.shared.state.borrow()
    }

    fn disconnect_reason(&self) -> Option<String> {
        if self.shared.closing.load(Ordering::Relaxed) { None } else { self.link.disconnect_reason() }
    }

    async fn wait_closed(&self) {
        let _ = self.shared.state.subscribe().wait_for(|state| *state == SessionState::Closed).await;
    }

    async fn wait_idle(&self) -> Result<()> {
        let mut state = self.shared.state.subscribe();
        state.wait_for(|s| matches!(s, SessionState::Idle | SessionState::Closed)).await.map_err(|_| Error::new(Errc::Closed, "the session is closed"))?;
        Ok(())
    }

    async fn shutdown(&self) -> Result<()> {
        self.shared.closing.store(true, Ordering::Relaxed);
        if let Some(quit) = self.shared.dialect.quit {
            let _ = self.link.send(&quit());
        }
        self.link.shutdown(SHUTDOWN_GRACE).await;
        self.shared.close();
        Ok(())
    }
}

pub struct EngineAdapter<M: 'static> {
    pub dialect: &'static Dialect<M>,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub missing: Option<String>,
    learned: Mutex<Option<Capabilities>>,
    guard: Option<Arc<dyn LaunchGuard>>,
}

impl<M: Send + 'static> EngineAdapter<M> {
    pub fn new(dialect: &'static Dialect<M>, program: impl Into<PathBuf>) -> Self {
        Self { dialect, program: program.into(), args: Vec::new(), missing: None, learned: Mutex::default(), guard: None }
    }

    /// Attach the safeguards consulted for every session launch (not for availability probes).
    pub fn with_guard(mut self, guard: Arc<dyn LaunchGuard>) -> Self {
        self.guard = Some(guard);
        self
    }

    async fn open(&self, config: &SessionConfig, start: &Start<'_>, sink: Arc<dyn PatchSink>) -> Result<(Engine<M>, Option<String>)> {
        let dialect = self.dialect;
        if config.delegated_access.is_some_and(|level| !dialect.delegation_access.contains(&level)) {
            return fail(Errc::Unsupported, "target_access_unsupported");
        }
        let mut cmd = super::proc::session_command(config, &self.program);
        cmd.args(&self.args);
        // Availability and sign-in probes don't take a turn, so they skip admission and attach no guard at
        // all: a probe must never read or write the shared STOP, cooldown or runs.log.
        let guard = match (&self.guard, start) {
            (Some(prototype), start) if !matches!(start, Start::Probe) => Some(prototype.child()),
            _ => None,
        };
        if let Some(guard) = &guard {
            guard.before_launch().await?;
        }
        // Do not check startup files before an admission wait.
        (dialect.launch)(&mut cmd, config, start)?;
        let mut mapper = match start {
            Start::Resume(dom) | Start::Fork(dom) => (dialect.resume_mapper)(dom, config)?,
            Start::Probe | Start::New => (dialect.new_mapper)(insert_root(&DomWriter::new(&*sink), dialect.harness, config)?, config)?,
        };
        let state = watch::Sender::new((dialect.ledger)(&mut mapper).state());
        let (writer, next, closing) = (OnceLock::new(), AtomicU64::new(1), AtomicBool::new(false));
        let shared = Arc::new(Shared { dialect, mapper: Mutex::new(mapper), sink, state, writer, next, closing, guard: guard.clone() });
        let owner = if matches!(start, Start::Probe) { Owner::Job(format!("{} availability", dialect.harness)) } else { Owner::Session(config.session_id.clone()) };
        track_tokio(&mut cmd, owner).map_err(|error| super::rpc::startup_error(dialect.harness, "spawn", RpcError::Io(error)))?;
        let link = StdioRpc::spawn(cmd, dialect.framing, shared.clone()).map_err(|error| super::rpc::startup_error(dialect.harness, "spawn", error))?;
        let _ = shared.writer.set(link.writer());
        let engine = Engine { shared, link: Arc::new(link) };
        match (dialect.setup)(engine.clone(), config, start).await {
            Ok(answer) => {
                if let Some(guard) = &guard {
                    guard.started();
                }
                Ok((engine, answer))
            }
            Err(error) => {
                let _ = engine.shutdown().await;
                Err(error)
            }
        }
    }

    async fn session(&self, config: SessionConfig, start: Start<'_>, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        let harness = self.dialect.harness;
        // No engine dialect implements the sandbox-only launch that keeps a worker's harness
        // away from host tools and settings.
        refuse_sandbox_launch(harness, &config)?;
        if matches!(start, Start::Resume(_) | Start::Fork(_)) && start.native().is_none() {
            return fail(Errc::Corrupt, format!("the {harness} session has no native session id"));
        }
        let (engine, native) = self.open(&config, &start, sink).await?;
        let (ledger, caps) = (self.dialect.ledger, self.dialect.caps);
        let learned = engine.with(|m, w| {
            if let Some(native) = native.filter(|native| Some(native.as_str()) != start.native()) {
                w.set(ledger(m).session, attr::NATIVE_ID, native)?;
            }
            Ok(caps(Some(&*m)))
        })?;
        *self.learned.locked() = Some(learned);
        Ok(Box::new(engine))
    }
}

#[async_trait]
impl<M: Send + 'static> Adapter for EngineAdapter<M> {
    fn harness(&self) -> &'static str {
        self.dialect.harness
    }

    async fn availability(&self) -> Availability {
        let found = match self.dialect.probe {
            Probe::Handshake => Availability::ready(omgui_util::exec::which(&self.program), None),
            Probe::Version | Probe::Session => Availability::probe(&self.program, &["--version"]).await,
        };
        if !found.is_ready() || matches!(self.dialect.probe, Probe::Version) {
            return found;
        }
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        let config = SessionConfig { cwd, executable: found.executable.clone(), session_id: "availability-probe".into(), ..SessionConfig::default() };
        let probe = async {
            let (engine, answer) = self.open(&config, &Start::Probe, Arc::new(MemorySink::new())).await?;
            engine.shutdown().await.map(|()| answer)
        };
        let probed = tokio::time::timeout(Availability::PROBE_TIMEOUT, probe).await;
        let shown = config.executable.as_ref().unwrap_or(&self.program).display();
        let (status, reason) = match probed {
            Ok(Ok(answer)) if matches!(self.dialect.probe, Probe::Handshake) => return Availability { detail: answer, ..found },
            Ok(Ok(_)) => return found,
            Ok(Err(error)) => {
                let status = match error.code {
                    Errc::NotFound => AvailabilityStatus::NotInstalled,
                    Errc::Unsupported => AvailabilityStatus::Incompatible,
                    Errc::Io => AvailabilityStatus::Unreachable,
                    _ => AvailabilityStatus::Failed,
                };
                let missing = self.missing.clone().filter(|_| matches!(status, AvailabilityStatus::NotInstalled | AvailabilityStatus::Unreachable));
                (status, missing.unwrap_or_else(|| format!("{shown}: {}", error.msg)))
            }
            Err(_) => (AvailabilityStatus::Failed, format!("{shown} didn't answer")),
        };
        Availability { executable: found.executable.clone(), version: found.version.clone(), ..Availability::unavailable(status, reason) }
    }

    fn capabilities(&self) -> Capabilities {
        self.learned.locked().clone().unwrap_or_else(|| (self.dialect.caps)(None))
    }

    fn delegation_access(&self) -> &'static [AccessLevel] {
        self.dialect.delegation_access
    }

    fn interop_restriction(&self) -> Option<&'static str> {
        self.dialect.interop_restriction
    }

    fn launch_review(&self, cwd: &Path) -> Result<Vec<LaunchReviewFile>> {
        (self.dialect.launch_review)(cwd)
    }

    async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        self.session(config, Start::New, sink).await
    }

    async fn resume(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        self.session(config, Start::Resume(dom), sink).await
    }

    async fn fork(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        self.session(config, Start::Fork(dom), sink).await
    }

    fn import(&self, native: &Path, sink: &dyn PatchSink) -> Result<()> {
        self.dialect.import.map_or_else(|| Err(unsupported(self.dialect.harness, "import")), |import| import(native, sink))
    }

    fn export(&self, dom: &Dom, out: &Path) -> Result<()> {
        self.dialect.export.map_or_else(|| Err(unsupported(self.dialect.harness, "export")), |export| export(dom, out))
    }
}
