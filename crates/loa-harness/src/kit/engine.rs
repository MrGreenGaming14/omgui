//! The engine: one session type for every harness. A harness is a [`Dialect`], a `static` of plain functions
//! over its mapper `M`; the engine owns the process or server link, the mapper lock, the session state, the
//! `<ext>` kept for frames that don't decode, start/resume/fork, availability and shutdown.
//!
//! The dialect contract:
//! - `wire`: [`Wire::Stdio`] (JSON lines in a [`Framing`]: `JsonRpc2` or the harness's own) or [`Wire::Http`]
//!   (requests `"VERB /path"` with a JSON body to the adapter's URL, events by server-sent events).
//! - `launch(cmd, config, start)`: the harness's arguments (program, adapter args, cwd, env are set); refuses
//!   configs or starts it can't honour (`Start::Fork`, host tools) with `Errc::Unsupported` before any write.
//! - `new_mapper(root, config)`, `resume_mapper(dom, config)`: the mapper of a new, resumed or forked session.
//! - `setup(engine, config, start)`: the handshake through [`Engine::request`]; returns the harness's session id
//!   (written as `native_id` when it changed), or under `Start::Probe` the availability detail.
//! - `decode(m, w, frame)`: one inbound [`Frame`] in read order under the mapper lock, to DOM writes; returns
//!   [`Out`]s: frames to write back, or `Out::Answer`, the async answer to the request being decoded. Requests
//!   that become decisions keep their id in the mapper and are answered from `command(Cmd::Answer)`.
//!   `Errc::Parse`/`Errc::Protocol` keeps the frame as `<ext type="unparsed|untranslated">`.
//! - `command(engine, cmd)`: one [`Cmd`] to traffic via `request`/`send`/`feed`; the engine checks `Busy`/`Closed`
//!   first and records `model`/`effort` on the root after `SetModel`/`SetEffort` (the dialect records the mode).
//! - `models` reads the `Cmd::Models` reply; `ledger`; `quit`, a frame sent before stdin closes; `caps(None)`, then
//!   `caps(Some(m))` after each start (capabilities learned from the handshake); `probe`; native `import`/`export`.
//!
//! omp2 and acp run on it; acp shows requests (`fs/*`, `terminal/*` as `Out::Answer`, permissions as decisions).
//! The others plug in like this:
//! - codex: `Wire::Stdio(&JsonRpc2 { header: false })`; `setup` sends `initialize`, `initialized` and
//!   `thread/start|resume|fork` (the fork point read from the mapper); approvals become decisions, `item/tool/call`
//!   an `Out::Answer` over `loa_contracts::tools::call` with the host tools the mapper took from the config.
//! - claude: its control-protocol `Framing`; `launch` maps `Start::Resume`/`Start::Fork` to `--resume`/
//!   `--fork-session`; `can_use_tool` becomes a decision, `mcp_message` an `Out::Answer` over the host tools.
//! - opencode: `Wire::Http { events: "/event", cwd_header: "x-opencode-directory" }` with the server URL as the
//!   adapter's program and `Probe::Handshake`, whose `setup` reads `GET /global/health` under `Start::Probe`.
//! - omp: its v1/v2 `Framing`; `setup` waits for `ready` and negotiates, sending `fork` under `Start::Fork`; host
//!   tool calls are `Out::Answer`s.

use super::ledger::{TurnLedger, insert_root};
use super::rpc::{self, Framing, Inbound, RpcError, StdioRpc, Writer};
use async_trait::async_trait;
use loa_contracts::harness::{
    Adapter, Answer, Availability, AvailabilityStatus, Capabilities, HarnessModel, HarnessSession, ModelSelection, Prompt, SessionConfig,
    SessionState, unsupported,
};
use loa_core::{Dom, DomWriter, ElementKind, MemorySink, NodeId, PatchSink, SessionMode, attr};
use loa_util::LockExt;
use loa_util::error::{Errc, Error, Result, fail};
use loa_util::exec::NoWindow;
use serde_json::Value as Json;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::watch;

/// The boxed future a dialect's async functions return.
pub type Fut<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;
/// The answer to a request from the harness, in the wire's error shape.
pub type Reply = Pin<Box<dyn Future<Output = rpc::Result<Json>> + Send>>;

/// How long shutdown waits for the harness to exit after stdin closed.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// A session operation for the dialect to put on the wire.
pub enum Cmd {
    Prompt(Prompt),
    Interrupt,
    Answer(NodeId, Answer),
    SetModel(ModelSelection),
    SetEffort(String),
    SetMode(SessionMode),
    Compact(Option<String>),
    Models,
}

/// How a session opens.
pub enum Start<'a> {
    /// An availability probe: the handshake only.
    Probe,
    New,
    /// The harness's own session behind `dom`.
    Resume(&'a Dom),
    /// A copy of the harness's session behind `dom`.
    Fork(&'a Dom),
}

impl Start<'_> {
    /// The harness's session id recorded on a resumed or forked DOM.
    pub fn native(&self) -> Option<&str> {
        match self {
            Start::Resume(dom) | Start::Fork(dom) => dom.root()?.str_attr(attr::NATIVE_ID),
            Start::Probe | Start::New => None,
        }
    }
}

/// One inbound frame, in read order.
pub enum Frame<'a> {
    /// A notification (stdio) or an event (HTTP), with its method when the wire has one.
    Note(&'a str, &'a Json),
    /// A request from the harness: id, method, params.
    Request(&'a Json, &'a str, &'a Json),
    /// The response to a request this side sent (id as `rpc::id_key` renders it), before its waiter sees it.
    Response(&'a str, &'a rpc::Result<Json>),
    /// The link is gone; `true` when [`HarnessSession::shutdown`] asked for it.
    Closed(bool),
}

/// What decoding a frame sends back.
pub enum Out {
    Frame(Json),
    /// Answers the request being decoded once it resolves, on its own task.
    Answer(Reply),
}

/// How the engine talks to the harness.
pub enum Wire {
    /// JSON lines on the child's stdio.
    Stdio(&'static dyn Framing),
    /// A server at the adapter's program (a URL): events from `GET events`, the session cwd in `cwd_header`.
    #[cfg(feature = "http")]
    Http { events: &'static str, cwd_header: &'static str },
}

/// What availability checks.
pub enum Probe {
    /// `--version`.
    Version,
    /// `--version`, then a probe session.
    Session,
    /// A probe session only; its setup's answer is the detail.
    Handshake,
}

/// One harness protocol, as plain functions over its mapper `M`.
pub struct Dialect<M: 'static> {
    pub harness: &'static str,
    pub wire: Wire,
    pub caps: fn(Option<&M>) -> Capabilities,
    pub launch: fn(&mut Command, &SessionConfig, &Start<'_>) -> Result<()>,
    pub setup: for<'a> fn(Engine<M>, &'a SessionConfig, &'a Start<'a>) -> Fut<'a, Option<String>>,
    pub decode: fn(&mut M, &DomWriter<'_>, Frame<'_>) -> Result<Vec<Out>>,
    pub command: fn(Engine<M>, Cmd) -> Fut<'static, Json>,
    pub models: fn(Json) -> Result<Vec<HarnessModel>>,
    pub ledger: fn(&mut M) -> &mut TurnLedger<String>,
    pub quit: Option<fn() -> Json>,
    pub new_mapper: fn(NodeId, &SessionConfig) -> Result<M>,
    pub resume_mapper: fn(&Dom, &SessionConfig) -> Result<M>,
    pub import: Option<fn(&Path, &dyn PatchSink) -> Result<()>>,
    pub export: Option<fn(&Dom, &Path) -> Result<()>>,
    pub probe: Probe,
}

struct Shared<M: 'static> {
    dialect: &'static Dialect<M>,
    mapper: Mutex<M>,
    sink: Arc<dyn PatchSink>,
    state: watch::Sender<SessionState>,
    writer: OnceLock<Writer<&'static dyn Framing>>,
    next: AtomicU64,
    closing: AtomicBool,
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

    /// Decodes `frame` (`raw` on the wire), writes what it sends back and spawns its answers.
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
        let (Some((id, method)), Wire::Stdio(framing)) = (request, &self.dialect.wire) else {
            return fail(Errc::Internal, "an answer outside a request");
        };
        let (writer, id, method, framing) = (self.writer.get().cloned(), id.clone(), method.to_owned(), *framing);
        tokio::spawn(async move {
            let frame = framing.response(id, &method, reply.await);
            if let Some(Err(error)) = writer.map(|writer| writer.send(&frame)) {
                tracing::warn!(%error, method, "couldn't answer the harness");
            }
        });
        Ok(())
    }

    /// Keeps a frame the dialect couldn't use as `<ext>` under the session.
    fn keep(&self, frame: &Json, error: &Error) -> Result<()> {
        let kind = if error.code == Errc::Parse { "unparsed" } else { "untranslated" };
        let attrs = [(attr::HARNESS, self.dialect.harness), (attr::TYPE, kind), ("x-error", error.msg.as_str())];
        let ledger = self.dialect.ledger;
        self.with(|m, w| w.insert(ledger(m).session, ElementKind::Ext, attrs, frame.to_string()).map(drop))
    }

    /// One server-sent event.
    #[cfg(feature = "http")]
    fn event(&self, data: &str) {
        match serde_json::from_str::<Json>(data) {
            Ok(event) => self.inbound(Frame::Note("", &event), &event),
            Err(error) => report(self.keep(&Json::from(data), &Error::new(Errc::Parse, error.to_string())), self.dialect.harness),
        }
    }

    /// Tells the dialect the link is gone, once, and closes the ledger.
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
        self.inbound(Frame::Response(id, result), result.as_ref().unwrap_or(&Json::Null));
    }

    async fn on_closed(&self, _: Option<std::process::ExitStatus>, _: &str) {
        self.close();
    }
}

enum Link {
    Stdio(StdioRpc<&'static dyn Framing>),
    #[cfg(feature = "http")]
    Http(super::http::Http),
}

/// One running session of any harness; cheap to clone. Dropping the last clone kills the harness.
pub struct Engine<M: 'static> {
    shared: Arc<Shared<M>>,
    link: Arc<Link>,
}

impl<M: 'static> Clone for Engine<M> {
    fn clone(&self) -> Self {
        Self { shared: self.shared.clone(), link: self.link.clone() }
    }
}

impl<M: Send + 'static> Engine<M> {
    /// Sends a request (`"VERB /path"` over HTTP) under a fresh id and waits for its result.
    pub async fn request(&self, method: &str, params: Json) -> Result<Json> {
        match &*self.link {
            Link::Stdio(rpc) => Ok(rpc.request_as(Json::from(self.next_id()), method, params).await?),
            #[cfg(feature = "http")]
            Link::Http(http) => http.call(method, params).await,
        }
    }

    /// Writes a frame as is (stdio only).
    pub fn send(&self, frame: &Json) -> Result<()> {
        self.shared.write(frame)
    }

    /// A fresh request id, for requests the dialect frames itself.
    pub fn next_id(&self) -> u64 {
        self.shared.next.fetch_add(1, Ordering::Relaxed)
    }

    /// Runs `f` on the mapper with a writer to the session, then refreshes the state.
    pub fn with<T>(&self, f: impl FnOnce(&mut M, &DomWriter) -> Result<T>) -> Result<T> {
        self.shared.with(f)
    }

    /// [`Engine::with`], then writes the frames `f` returns.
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
        match self.state() {
            SessionState::Closed => return fail(Errc::Closed, "the session is closed"),
            SessionState::Idle => {}
            _ => return fail(Errc::Busy, "a turn is already running"),
        }
        self.run(Cmd::Prompt(prompt)).await.map(drop)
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
        let model = selection.model.clone();
        self.run(Cmd::SetModel(selection)).await?;
        self.set_root(attr::MODEL, model)
    }

    async fn set_mode(&self, mode: SessionMode) -> Result<()> {
        self.run(Cmd::SetMode(mode)).await.map(drop)
    }

    async fn models(&self) -> Result<Vec<HarnessModel>> {
        (self.shared.dialect.models)(self.run(Cmd::Models).await?)
    }

    async fn set_effort(&self, effort: String) -> Result<()> {
        self.run(Cmd::SetEffort(effort.clone())).await?;
        self.set_root(attr::EFFORT, effort)
    }

    async fn compact(&self, instructions: Option<String>) -> Result<()> {
        self.run(Cmd::Compact(instructions)).await.map(drop)
    }

    fn harness(&self) -> &'static str {
        self.shared.dialect.harness
    }

    fn state(&self) -> SessionState {
        *self.shared.state.borrow()
    }

    async fn wait_idle(&self) -> Result<()> {
        let mut state = self.shared.state.subscribe();
        state.wait_for(|s| matches!(s, SessionState::Idle | SessionState::Closed)).await.map_err(|_| Error::new(Errc::Closed, "the session is closed"))?;
        Ok(())
    }

    /// Sends the dialect's quit frame, closes stdin, and kills the harness after a grace period.
    async fn shutdown(&self) -> Result<()> {
        self.shared.closing.store(true, Ordering::Relaxed);
        match &*self.link {
            Link::Stdio(rpc) => {
                if let Some(quit) = self.shared.dialect.quit {
                    let _ = rpc.send(&quit());
                }
                rpc.shutdown(SHUTDOWN_GRACE).await;
            }
            #[cfg(feature = "http")]
            Link::Http(http) => http.stop(),
        }
        self.shared.close();
        Ok(())
    }
}

/// The adapter of a harness that runs on the engine.
pub struct EngineAdapter<M: 'static> {
    pub dialect: &'static Dialect<M>,
    /// The program, or an HTTP dialect's server URL; `SessionConfig::executable` overrides it.
    pub program: PathBuf,
    /// Arguments before the dialect's own.
    pub args: Vec<String>,
    /// What availability says when the program or server isn't there.
    pub missing: Option<String>,
    learned: Mutex<Option<Capabilities>>,
}

impl<M: Send + 'static> EngineAdapter<M> {
    pub fn new(dialect: &'static Dialect<M>, program: impl Into<PathBuf>) -> Self {
        Self { dialect, program: program.into(), args: Vec::new(), missing: None, learned: Mutex::default() }
    }

    /// Validates `config` for `start`, writes the root of a new session, connects and runs the setup.
    async fn open(&self, config: &SessionConfig, start: &Start<'_>, sink: Arc<dyn PatchSink>) -> Result<(Engine<M>, Option<String>)> {
        let dialect = self.dialect;
        let target = config.executable.as_ref().unwrap_or(&self.program);
        let mut cmd = Command::new(loa_util::exec::resolve(target));
        cmd.no_window();
        cmd.args(&self.args).current_dir(&config.cwd).envs(&config.env);
        (dialect.launch)(&mut cmd, config, start)?;
        let mut mapper = match start {
            Start::Resume(dom) | Start::Fork(dom) => (dialect.resume_mapper)(dom, config)?,
            Start::Probe | Start::New => (dialect.new_mapper)(insert_root(&DomWriter::new(&*sink), dialect.harness, config)?, config)?,
        };
        let state = watch::Sender::new((dialect.ledger)(&mut mapper).state());
        let (writer, next, closing) = (OnceLock::new(), AtomicU64::new(1), AtomicBool::new(false));
        let shared = Arc::new(Shared { dialect, mapper: Mutex::new(mapper), sink, state, writer, next, closing });
        let link = match dialect.wire {
            Wire::Stdio(framing) => {
                let rpc = StdioRpc::spawn(cmd, framing, shared.clone())?;
                let _ = shared.writer.set(rpc.writer());
                Link::Stdio(rpc)
            }
            #[cfg(feature = "http")]
            Wire::Http { events, cwd_header } => {
                let (on_event, on_end) = (shared.clone(), shared.clone());
                let header = (cwd_header, config.cwd.to_string_lossy().into_owned());
                Link::Http(super::http::Http::open(&target.to_string_lossy(), header, events, move |data| on_event.event(data), move || on_end.close()).await?)
            }
        };
        let engine = Engine { shared, link: Arc::new(link) };
        match (dialect.setup)(engine.clone(), config, start).await {
            Ok(answer) => Ok((engine, answer)),
            Err(error) => {
                let _ = engine.shutdown().await;
                Err(error)
            }
        }
    }

    async fn session(&self, config: SessionConfig, start: Start<'_>, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        let harness = self.dialect.harness;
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
            Probe::Handshake => Availability::ready(None, None),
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
                    // A server that isn't listening.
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
