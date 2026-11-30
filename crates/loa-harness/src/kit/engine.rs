//! The engine: one session type for every harness. A harness plugs in as a [`Dialect`], a `static` of plain
//! functions; the engine owns the rest.
//!
//! The engine owns the child process and its stdio transport (JSON lines through the dialect's [`Framing`]),
//! the mapper behind one lock, the session state derived from the mapper's [`TurnLedger`], the `<ext>` kept
//! for frames that don't decode, the session state checks (`Busy`, `Closed`), recording `model`/`effort` on
//! the root, availability probing, `start`/`resume` (root insert, native id), and shutdown.
//!
//! A dialect supplies, as `fn` fields:
//! - `launch`: arguments of the harness command (program, cwd, env and no-window are set already); refuses
//!   configs it can't honour with `Errc::Unsupported` before anything is written.
//! - `setup`: the handshake after spawn, through [`Engine::request`]; returns the harness's session id.
//! - `decode`: one inbound frame to DOM writes on the mapper `M`; returns frames to write back. A
//!   `Errc::Parse`/`Errc::Protocol` error keeps the frame as `<ext type="unparsed|untranslated">`.
//! - `command`: one [`Cmd`] to wire traffic via [`Engine::request`]/[`Engine::send`]/[`Engine::with`];
//!   unsupported commands return [`unsupported`].
//! - `models`: the reply to [`Cmd::Models`]; `ledger`: the mapper's ledger; `quit`: an exit frame sent
//!   before stdin closes; `caps`; `new_mapper`/`resume_mapper`; optional native `import`/`export`;
//!   `probe`: availability also starts a session.
//!
//! omp2 (`crate::omp2`) is the reference dialect:
//! ```ignore
//! pub static DIALECT: Dialect<Omp2Mapper> = Dialect {
//!     harness: "omp2", framing: &Frames, caps, launch, setup, decode, command, models,
//!     ledger: |m| &mut m.ledger, quit: Some(|| json!({"type": "quit", "id": "loa-quit"})),
//!     new_mapper: Omp2Mapper::new, resume_mapper: Omp2Mapper::from_dom, import: None, export: None, probe: true,
//! };
//! // decode: `m.input(w, Input::deserialize(frame)?)`; command: `Cmd::Prompt` begins the turn on the mapper,
//! // then `e.request("prompt", params)`, finishing the turn as an error if the request fails.
//! let adapter = EngineAdapter { dialect: &DIALECT, executable: "omp".into() };
//! ```
//! Every frame decodes under the mapper lock and DOM writes go through the [`DomWriter`] handed in, so a
//! dialect never touches the sink, the process or the state channel itself.

use super::ledger::{TurnLedger, insert_root};
use super::rpc::{Framing, Inbound, RpcError, StdioRpc, Writer};
use async_trait::async_trait;
use loa_contracts::harness::{
    Adapter, Answer, Availability, AvailabilityStatus, Capabilities, HarnessModel, HarnessSession, ModelSelection, Prompt,
    SessionConfig, SessionState, unsupported,
};
use loa_core::{Dom, DomWriter, ElementKind, MemorySink, NodeId, PatchSink, attr};
use loa_util::LockExt;
use loa_util::error::{Errc, Error, Result, fail};
use loa_util::exec::NoWindow;
use serde_json::Value as Json;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::watch;

/// The boxed future a dialect's async functions return.
pub type Fut<T> = Pin<Box<dyn Future<Output = Result<T>> + Send>>;

/// How long shutdown waits for the harness to exit after stdin closed.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// A session operation for the dialect to put on the wire.
pub enum Cmd {
    Prompt(Prompt),
    Interrupt,
    Answer(NodeId, Answer),
    SetModel(ModelSelection),
    SetEffort(String),
    Compact(Option<String>),
    Models,
}

/// One harness protocol, as plain functions over its mapper `M`.
pub struct Dialect<M: 'static> {
    pub harness: &'static str,
    pub framing: &'static dyn Framing,
    pub caps: fn() -> Capabilities,
    /// Adds the harness's arguments; `resume` is its own session id.
    pub launch: fn(&mut Command, &SessionConfig, Option<&str>) -> Result<()>,
    pub setup: fn(Engine<M>) -> Fut<Option<String>>,
    pub decode: fn(&mut M, &DomWriter, &str, &Json) -> Result<Vec<Json>>,
    pub command: fn(Engine<M>, Cmd) -> Fut<Json>,
    pub models: fn(Json) -> Result<Vec<HarnessModel>>,
    pub ledger: fn(&mut M) -> &mut TurnLedger<String>,
    pub quit: Option<fn() -> Json>,
    pub new_mapper: fn(NodeId) -> M,
    pub resume_mapper: fn(&Dom) -> M,
    pub import: Option<fn(&Path, &dyn PatchSink) -> Result<()>>,
    pub export: Option<fn(&Dom, &Path) -> Result<()>>,
    /// Availability starts (and stops) a session, not just `--version`.
    pub probe: bool,
}

struct Shared<M: 'static> {
    dialect: &'static Dialect<M>,
    mapper: Mutex<M>,
    sink: Arc<dyn PatchSink>,
    state: watch::Sender<SessionState>,
    writer: OnceLock<Writer<&'static dyn Framing>>,
}

impl<M: Send + 'static> Shared<M> {
    fn with<T>(&self, f: impl FnOnce(&mut M, &DomWriter) -> Result<T>) -> Result<T> {
        let mut mapper = self.mapper.locked();
        let result = f(&mut mapper, &DomWriter::new(&*self.sink));
        self.state.send_replace((self.dialect.ledger)(&mut mapper).state());
        result
    }

    /// Keeps a frame the dialect couldn't use as `<ext>` under the session.
    fn keep(&self, frame: &Json, error: &Error) -> Result<()> {
        let kind = if error.code == Errc::Parse { "unparsed" } else { "untranslated" };
        let attrs = [(attr::HARNESS, self.dialect.harness), (attr::TYPE, kind), ("x-error", error.msg.as_str())];
        let ledger = self.dialect.ledger;
        self.with(|m, w| w.insert(ledger(m).session, ElementKind::Ext, attrs, frame.to_string()).map(drop))
    }
}

#[async_trait]
impl<M: Send + 'static> Inbound for Shared<M> {
    async fn on_request(&self, method: &str, _: Json) -> std::result::Result<Json, RpcError> {
        Err(RpcError::Protocol(format!("{} sent an unexpected request `{method}`", self.dialect.harness)))
    }

    async fn on_notification(&self, method: &str, frame: Json) {
        let result = match self.with(|m, w| (self.dialect.decode)(m, w, method, &frame)) {
            Ok(replies) => replies.iter().try_for_each(|reply| -> Result<()> { Ok(self.writer.get().map_or(Ok(()), |out| out.send(reply))?) }),
            Err(error) if matches!(error.code, Errc::Parse | Errc::Protocol) => self.keep(&frame, &error),
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            tracing::error!(%error, harness = self.dialect.harness, "harness frame handling failed");
        }
    }

    async fn on_closed(&self, _: Option<std::process::ExitStatus>, _: &str) {
        let ledger = self.dialect.ledger;
        let _ = self.with(|m, _| Ok(ledger(m).close()));
    }
}

/// One running session of any harness; cheap to clone.
pub struct Engine<M: 'static> {
    shared: Arc<Shared<M>>,
    rpc: Arc<StdioRpc<&'static dyn Framing>>,
}

impl<M: 'static> Clone for Engine<M> {
    fn clone(&self) -> Self {
        Self { shared: self.shared.clone(), rpc: self.rpc.clone() }
    }
}

impl<M: Send + 'static> Engine<M> {
    /// Spawns `cmd` and runs the dialect's setup; returns the session and the harness's own session id.
    pub async fn start(dialect: &'static Dialect<M>, cmd: Command, mut mapper: M, sink: Arc<dyn PatchSink>) -> Result<(Self, Option<String>)> {
        let state = watch::Sender::new((dialect.ledger)(&mut mapper).state());
        let shared = Arc::new(Shared { dialect, mapper: Mutex::new(mapper), sink, state, writer: OnceLock::new() });
        let rpc = StdioRpc::spawn(cmd, dialect.framing, shared.clone())?;
        let _ = shared.writer.set(rpc.writer());
        let engine = Self { shared, rpc: Arc::new(rpc) };
        match (dialect.setup)(engine.clone()).await {
            Ok(native) => Ok((engine, native)),
            Err(error) => {
                let _ = engine.shutdown().await;
                Err(error)
            }
        }
    }

    /// Sends a request under a fresh id and waits for its result.
    pub async fn request(&self, method: &str, params: Json) -> Result<Json> {
        Ok(self.rpc.request_as(Json::from(self.rpc.next_id()), method, params).await?)
    }

    /// Writes a frame as is.
    pub fn send(&self, frame: &Json) -> Result<()> {
        Ok(self.rpc.send(frame)?)
    }

    /// Runs `f` on the mapper with a writer to the session, then refreshes the state.
    pub fn with<T>(&self, f: impl FnOnce(&mut M, &DomWriter) -> Result<T>) -> Result<T> {
        self.shared.with(f)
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
        if let Some(quit) = self.shared.dialect.quit {
            let _ = self.rpc.send(&quit());
        }
        self.rpc.shutdown(SHUTDOWN_GRACE).await;
        let ledger = self.shared.dialect.ledger;
        self.with(|m, _| Ok(ledger(m).close()))
    }
}

/// The adapter of a harness that runs on the engine.
pub struct EngineAdapter<M: 'static> {
    pub dialect: &'static Dialect<M>,
    /// Run when `SessionConfig::executable` is unset.
    pub executable: PathBuf,
}

impl<M: Send + 'static> EngineAdapter<M> {
    fn command(&self, config: &SessionConfig, resume: Option<&str>) -> Result<Command> {
        let mut cmd = Command::new(loa_util::exec::resolve(config.executable.as_ref().unwrap_or(&self.executable)));
        cmd.no_window();
        cmd.current_dir(&config.cwd).envs(&config.env);
        (self.dialect.launch)(&mut cmd, config, resume)?;
        Ok(cmd)
    }
}

#[async_trait]
impl<M: Send + 'static> Adapter for EngineAdapter<M> {
    fn harness(&self) -> &'static str {
        self.dialect.harness
    }

    async fn availability(&self) -> Availability {
        let found = Availability::probe(&self.executable, &["--version"]).await;
        let Some(executable) = found.executable.clone().filter(|_| found.is_ready() && self.dialect.probe) else { return found };
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        let config = SessionConfig { cwd, executable: Some(executable.clone()), session_id: "availability-probe".into(), ..SessionConfig::default() };
        let probe = async { self.start(config, Arc::new(MemorySink::new())).await?.shutdown().await };
        let shown = executable.display();
        match tokio::time::timeout(Availability::PROBE_TIMEOUT, probe).await {
            Ok(Ok(())) => found,
            Ok(Err(error)) if error.code == Errc::Unsupported => Availability {
                executable: Some(executable.clone()),
                version: found.version.clone(),
                ..Availability::unavailable(AvailabilityStatus::Incompatible, format!("{shown}: {error}"))
            },
            Ok(Err(error)) => Availability::unavailable(AvailabilityStatus::Failed, format!("{shown}: {error}")),
            Err(_) => Availability::unavailable(AvailabilityStatus::Failed, format!("{shown} didn't answer")),
        }
    }

    fn capabilities(&self) -> Capabilities {
        (self.dialect.caps)()
    }

    async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        let cmd = self.command(&config, None)?;
        let w = DomWriter::new(&*sink);
        let root = insert_root(&w, self.dialect.harness, &config)?;
        let (engine, native) = Engine::start(self.dialect, cmd, (self.dialect.new_mapper)(root), sink.clone()).await?;
        if let Some(native) = native {
            w.set(root, attr::NATIVE_ID, native)?;
        }
        Ok(Box::new(engine))
    }

    async fn resume(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        let native = dom.root().and_then(|root| root.str_attr(attr::NATIVE_ID));
        let native = native.ok_or_else(|| Error::new(Errc::Corrupt, format!("the {} session has no native session id", self.dialect.harness)))?;
        let cmd = self.command(&config, Some(native))?;
        Ok(Box::new(Engine::start(self.dialect, cmd, (self.dialect.resume_mapper)(dom), sink).await?.0))
    }

    fn import(&self, native: &Path, sink: &dyn PatchSink) -> Result<()> {
        self.dialect.import.map_or_else(|| Err(unsupported(self.dialect.harness, "import")), |import| import(native, sink))
    }

    fn export(&self, dom: &Dom, out: &Path) -> Result<()> {
        self.dialect.export.map_or_else(|| Err(unsupported(self.dialect.harness, "export")), |export| export(dom, out))
    }
}
