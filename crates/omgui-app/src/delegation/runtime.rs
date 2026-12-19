use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock, Weak, atomic::{AtomicU64, Ordering}};

use futures::FutureExt;
use omgui_bus::{SessionId, SessionWriter};
use omgui_tools_api::{CallCtx, ToolOutput, ToolSpec};
use omgui_tools::{interop_tool, supports_session_subagent};
use omgui_harness_runtime::{Adapter, SessionConfig};
use omgui_harness_api::{Answer, AvailabilityStatus, Capabilities, Prompt};
use omgui_core_api::{Dom, JobStatus, TurnStatus, attr};
use omgui_core_api::NodeId;
use omgui_jam::board::Boards;
use omgui_jam::run::RunStore;
use omgui_mcp::{HttpHost, ToolServer};
use omgui_settings::app::ConfigStore;
use omgui_settings_api::ProjectTools;
use omgui_util_api::LockExt;
use omgui_util_api::error::Errc;
use tokio::runtime::Handle;
use tokio::sync::{broadcast, mpsc, watch};

use crate::{AppEvent, Application, jam};
use super::{AccessLevel, Delegate, DelegatedSend, Interop, InteropSettings, Operation, Outcome, Reply, Request, admission, child_decisions, launch_review, sessions};
use sessions::{Change, Sessions};

#[derive(Clone, Debug)]
pub enum OrchestrationEvent {
    Notice(String),
    ProgramStatus { root: String, run: String, path: String },
    Detached(String),
}

struct TargetInfo {
    label: String,
    available: bool,
    executable: Option<PathBuf>,
    models: Vec<String>,
    adapter: std::sync::Weak<dyn Adapter>,
}

impl TargetInfo {
    fn is_current(&self, adapter: &Arc<dyn Adapter>) -> bool {
        self.adapter.ptr_eq(&Arc::downgrade(adapter))
    }
}

pub(crate) struct Orchestration {
    services: OnceLock<Services>,
    state: Mutex<State>,
    inbox: Mutex<Option<mpsc::Receiver<Request>>>,
    events: broadcast::Sender<OrchestrationEvent>,
    executor: OnceLock<Handle>,
    host_start: tokio::sync::Mutex<()>,
    target_probe: tokio::sync::Mutex<()>,
}

impl Orchestration {
    pub(crate) fn new(data: &Path) -> Self {
        let (send, inbox) = mpsc::channel(32);
        let (events, _) = broadcast::channel(128);
        Self { services: OnceLock::new(), state: Mutex::new(State::new(send, data)), inbox: Mutex::new(Some(inbox)), events, executor: OnceLock::new(), host_start: Default::default(), target_probe: Default::default() }
    }
}

pub(crate) struct Services {
    pub config: ConfigStore,
    pub boards: Boards,
    pub run_store: RunStore,
    pub home: PathBuf,
}

pub(crate) struct State {
    pub interop: Interop,
    pub jam: jam::State,
    pub admission: admission::Queue,
    targets: BTreeMap<String, TargetInfo>,
    pub sent: HashMap<String, Option<NodeId>>,
    pub waiting_notice: HashSet<String>,
    pub probe_for_jam: bool,
    observed: HashMap<String, Cursor>,
}

struct Cursor {
    writer: Weak<SessionWriter>,
    revision: Arc<AtomicU64>,
    seq: Option<u64>,
    turn: Option<(NodeId, bool)>,
    waiting: HashSet<NodeId>,
}

impl Cursor {
    fn new(writer: &Arc<SessionWriter>, revision: &Arc<AtomicU64>) -> Self {
        Self { writer: Arc::downgrade(writer), revision: revision.clone(), seq: None, turn: None, waiting: HashSet::new() }
    }
}

impl State {
    fn new(send: mpsc::Sender<Request>, data: &Path) -> Self {
        Self { interop: Interop::new(send, data), jam: Default::default(), admission: Default::default(), targets: BTreeMap::new(), sent: HashMap::new(), waiting_notice: HashSet::new(), probe_for_jam: false, observed: HashMap::new() }
    }
}

pub(crate) struct Runtime<'a> {
    pub handle: &'a Application,
    pub services: &'a Services,
    pub state: &'a mut State,
}

impl Runtime<'_> {
    pub(crate) fn sessions(&self) -> Sessions<'_> { Sessions { handle: self.handle, sent: &self.state.sent } }
    pub(super) fn observed_working(&self, id: &str, session: &sessions::Session, dom: &Dom) -> bool {
        self.state.observed.get(id).is_some_and(|cursor| {
            cursor.seq == Some(dom.seq())
                && Arc::as_ptr(&session.writer) == cursor.writer.as_ptr()
                && cursor.waiting.is_empty()
                && cursor.turn.is_none_or(|(turn, _)| dom.get(turn).and_then(|node| node.str_attr(attr::STATUS)) != Some(TurnStatus::Waiting.as_str()))
        })
    }
    fn target(&self, id: &str) -> Option<(&TargetInfo, Arc<dyn Adapter>)> {
        let target = self.state.targets.get(id)?;
        let adapter = self.handle.adapter(id)?;
        target.is_current(&adapter).then_some((target, adapter))
    }
    pub(super) fn target_adapter(&self, id: &str) -> Result<Arc<dyn Adapter>, &'static str> {
        let adapter = self.handle.adapter(id).ok_or("target_unavailable")?;
        if adapter.interop_restriction().is_some() { return Err("target_interop_restricted"); }
        if !adapter.can_be_delegation_target() { return Err("target_access_unsupported"); }
        self.state.targets.get(id).filter(|target| target.available && target.is_current(&adapter))
            .map(|_| adapter).ok_or("target_unavailable")
    }
    pub(super) fn target_label(&self, id: &str) -> Option<&str> {
        self.target(id).map(|(target, _)| target.label.as_str())
    }
    pub(super) fn target_executable(&self, id: &str) -> Option<PathBuf> {
        self.target(id).and_then(|(target, _)| target.executable.clone())
            .or_else(|| self.services.config.load().ok()?.harness.executables.remove(id))
    }
    pub(super) fn available_targets(&self) -> impl Iterator<Item = (&str, &[String], Arc<dyn Adapter>)> + '_ {
        self.state.targets.iter().filter(|(_, target)| target.available).filter_map(|(id, target)| {
            let adapter = self.handle.adapter(id)?;
            (target.is_current(&adapter) && adapter.can_be_delegation_target())
                .then_some((id.as_str(), target.models.as_slice(), adapter))
        })
    }

    pub fn needs_target_probe(&self, id: &str) -> bool {
        self.handle.adapter(id).is_some_and(|adapter| adapter.can_be_delegation_target()
            && self.state.targets.get(id).is_none_or(|target| !target.is_current(&adapter)))
    }

    pub(super) fn has_unprobed_targets(&self, policy: &omgui_settings::app::InteropSettings) -> bool {
        self.handle.0.adapters.read().unwrap_or_else(std::sync::PoisonError::into_inner).iter()
            .any(|(&id, row)| policy.target(id) && row.adapter.can_be_delegation_target()
                && self.state.targets.get(id).is_none_or(|target| !target.is_current(&row.adapter)))
    }
    pub(super) fn configured_access(&self, id: &str) -> Option<String> {
        self.services.config.load().ok()?.harness.approval_modes.get(id).map(|preference| preference.mode.clone())
    }
    pub fn launch(&self, effects: Effects) { effects.launch(self.handle); }
    pub fn notify(&self, text: impl Into<String>) { self.handle.orchestration_notice(text); }
    pub fn report<T, E: std::fmt::Display>(&self, title: &str, result: Result<T, E>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(error) => { self.notify(format!("{title}: {error}")); None }
        }
    }
}

fn canonical_tool(name: &str) -> &str {
    if let Some(rest) = name.strip_prefix("loa/").or_else(|| name.strip_prefix("loa__")) { return rest; }
    if let Some(rest) = name.strip_prefix("loa_").filter(|rest| !rest.is_empty() && !rest.starts_with('_')) { return rest; }
    interop_tool(name).unwrap_or(name)
}

fn interop_tool_disabled(project: &ProjectTools, disabled: &[String], tool: &str) -> bool {
    let bare = canonical_tool(tool);
    let matches = |name: &str| name == tool || canonical_tool(name) == bare;
    disabled.iter().any(|name| matches(name))
        || project.disabled_tools.iter().any(|name| matches(name))
        || project.disabled_mcp_tools.get("loa").is_some_and(|tools| tools.iter().any(|name| matches(name)))
}

fn scope_interop_tool(tool: &mut ToolSpec, app: &Application, session: &str, project: Option<String>) {
    let run = Arc::clone(&tool.run);
    let weak = Arc::downgrade(&app.0);
    let name = tool.name.clone();
    let session = session.to_owned();
    tool.run = Arc::new(move |ctx: CallCtx, args: serde_json::Value| {
        let (weak, name, session, project, run) = (weak.clone(), name.clone(), session.clone(), project.clone(), Arc::clone(&run));
        async move {
            let Some(app) = weak.upgrade() else { return Err(omgui_util_api::error::err(Errc::Closed, "the application is closed")) };
            let app = Application(app);
            if ctx.session_id != session {
                return Err(omgui_util_api::error::err(Errc::PermissionDenied, format!("tool `{name}` belongs to a different session")));
            }
            let config = app.config().load().map_err(|_| omgui_util_api::error::err(Errc::PermissionDenied, "tool settings are unavailable"))?;
            let settings = config.project_tools(project.as_deref().unwrap_or_default());
            let disabled = omgui_mcp::session_disabled_tools(&settings);
            if interop_tool_disabled(&settings, &disabled, &name) {
                return Err(omgui_util_api::error::err(Errc::PermissionDenied, format!("tool `{name}` is disabled in this project")));
            }
            let output: ToolOutput = run(ctx, args).await?;
            Ok(output)
        }.boxed()
    });
}

type Job = Box<dyn FnOnce(Application) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;

#[must_use]
#[derive(Default)]
pub(crate) struct Effects(Vec<Job>);

impl Effects {
    pub fn none() -> Self { Self::default() }
    pub fn job<F: Future<Output = ()> + Send + 'static>(run: impl FnOnce(Application) -> F + Send + 'static) -> Self {
        Self(vec![Box::new(move |app| Box::pin(run(app)))])
    }
    pub fn batch(effects: impl IntoIterator<Item = Self>) -> Self {
        effects.into_iter().fold(Self::none(), |mut batch, next| {
            if batch.0.is_empty() { return next; }
            batch.0.extend(next.0);
            batch
        })
    }
    pub fn launch(self, app: &Application) {
        if self.0.is_empty() { return; }
        let executor = Handle::try_current().ok().or_else(|| app.0.orchestration.executor.get().cloned());
        let Some(executor) = executor else {
            app.orchestration_notice("Orchestration requires a Tokio runtime");
            return;
        };
        for run in self.0 { executor.spawn(run(app.clone())); }
    }
}

impl Application {
    pub fn use_orchestration_boards(&self, boards: Boards, home: PathBuf) {
        let run_store = match RunStore::open(self.data_dir().join("jam-runs")) {
            Ok(store) => store,
            Err(error) => { self.orchestration_notice(error.to_string()); return; }
        };
        let _ = self.0.orchestration.services.set(Services { config: self.config().clone(), boards, run_store, home });
    }

    pub fn orchestration_boards(&self) -> Result<Boards, String> {
        self.orchestration_services().map(|services| services.boards.clone())
    }

    pub fn jam_changes(&self) -> Result<(watch::Receiver<u64>, watch::Receiver<u64>), String> {
        let services = self.orchestration_services()?;
        Ok((services.boards.changes(), services.run_store.changes()))
    }

    pub(crate) fn orchestration_services(&self) -> Result<&Services, String> {
        let services = &self.0.orchestration.services;
        if let Some(services) = services.get() { return Ok(services); }
        let boards = Boards::open(self.data_dir().join("boards")).map_err(|error| error.to_string())?;
        let run_store = RunStore::open(self.data_dir().join("jam-runs")).map_err(|error| error.to_string())?;
        Ok(services.get_or_init(|| Services {
            config: self.config().clone(), boards, run_store,
            home: omgui_exec::paths::home().unwrap_or_else(|| PathBuf::from(".")),
        }))
    }

    pub(crate) fn try_orchestration<R>(&self, run: impl FnOnce(&mut Runtime<'_>) -> R) -> Result<R, String> {
        let services = self.orchestration_services()?;
        let mut state = self.0.orchestration.state.locked();
        Ok(run(&mut Runtime { services, state: &mut state, handle: self }))
    }

    pub(crate) fn with_orchestration(&self, run: impl FnOnce(&mut Runtime<'_>)) {
        if let Err(error) = self.try_orchestration(run) { self.orchestration_notice(error); }
    }

    pub fn launch_admission_status(&self) -> omgui_harness_api::workspace::LaunchAdmissionStatus {
        let state = self.0.orchestration.state.locked();
        state.admission.status(state.admission.read())
    }

    pub fn set_delegation_target(&self, adapter: &Arc<dyn Adapter>, label: &str, available: bool, executable: Option<PathBuf>) {
        let id = adapter.harness();
        let mut state = self.0.orchestration.state.locked();
        if self.adapter(id).is_none_or(|current| !Arc::ptr_eq(&current, adapter)) { return; }
        if let Some(target) = state.targets.get_mut(id).filter(|target| target.is_current(adapter)) {
            label.clone_into(&mut target.label);
            target.available = available;
            target.executable = executable;
        } else {
            state.targets.insert(id.to_owned(), TargetInfo {
                label: label.to_owned(), available, executable, models: Vec::new(), adapter: Arc::downgrade(adapter),
            });
        }
    }

    pub fn set_delegation_models<'a>(&self, models: impl IntoIterator<Item = (&'a str, Vec<String>)>) {
        let mut state = self.0.orchestration.state.locked();
        for (id, models) in models {
            if let Some(target) = state.targets.get_mut(id) { target.models = models; }
        }
    }

    pub fn subscribe_orchestration(&self) -> broadcast::Receiver<OrchestrationEvent> { self.0.orchestration.events.subscribe() }
    pub(crate) fn orchestration_event(&self, event: OrchestrationEvent) { let _ = self.0.orchestration.events.send(event); }
    pub(crate) fn orchestration_notice(&self, message: impl Into<String>) { self.orchestration_event(OrchestrationEvent::Notice(message.into())); }

    pub fn start_orchestration(&self) {
        if self.0.orchestration.executor.get().is_some() { return; }
        let Ok(executor) = Handle::try_current() else { return; };
        let boards = match self.orchestration_boards() {
            Ok(boards) => boards,
            Err(error) => { self.orchestration_notice(error); return; }
        };
        let mut inbox_slot = self.0.orchestration.inbox.locked();
        let Some(mut inbox) = inbox_slot.take() else { return; };
        let _ = omgui_workload::pressure_status();
        let _ = self.0.orchestration.executor.set(executor.clone());
        let mut journals = self.subscribe();
        let mut board = boards.subscribe();
        let weak = Arc::downgrade(&self.0);
        executor.spawn(async move {
            loop {
                tokio::select! {
                    request = inbox.recv() => {
                        let Some(app) = weak.upgrade().map(Application) else { break; };
                        let Some(request) = request else { break; };
                        app.handle_interop(request);
                    }
                    event = journals.recv() => {
                        let Some(app) = weak.upgrade().map(Application) else { break; };
                        use broadcast::error::RecvError;
                        match event {
                            Ok(AppEvent::Bound { session }) => app.observe_orchestration(&session),
                            Ok(AppEvent::Journal { session, seq }) => app.observe_revision(&session, Some(seq)),
                            Ok(AppEvent::Closed { session }) => app.orchestration_closed(&session),
                            Err(RecvError::Lagged(_)) => {
                                for session in app.bindings() { app.observe_orchestration(&session); }
                            }
                            Err(RecvError::Closed) => break,
                            _ => {}
                        }
                    }
                    event = board.recv() => {
                        let Some(app) = weak.upgrade().map(Application) else { break; };
                        match event {
                            Ok(event) => app.with_orchestration(|runtime| {
                                let effects = jam::pings::event(runtime, event);
                                runtime.launch(effects);
                            }),
                            Err(broadcast::error::RecvError::Lagged(_)) => {},
                            Err(broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            }
        });
        self.with_orchestration(|runtime| {
            let effects = jam::runner::boot(runtime);
            runtime.launch(effects);
        });
    }

    pub fn interop_tools(&self) -> Vec<ToolSpec> { self.0.orchestration.state.locked().interop.tools() }
    pub fn session_interop_tools(&self, harness: &str) -> Vec<ToolSpec> { self.0.orchestration.state.locked().interop.session_tools(harness) }
    pub fn interop_server(&self) -> ToolServer {
        let mut tools = self.interop_tools();
        tools.push(child_decisions::question_spec(&self.0.orchestration.state.locked().interop.send));
        let app = Arc::downgrade(&self.0);
        ToolServer::new(tools, "loa").with_tool_filter(move |name, ctx| {
            let (Some(ctx), Some(app)) = (ctx, app.upgrade()) else { return false };
            let project = {
                let state = app.orchestration.state.locked();
                if !state.interop.callers.contains_key(&ctx.session_id) || !state.interop.extensions.tool_enabled(name) { return false; }
                match name {
                    "subagent" if !ctx.harness.as_deref().is_some_and(supports_session_subagent) => return false,
                    "task_question" if !(state.interop.live.contains_key(&ctx.session_id)
                        || state.interop.idle.contains_key(&ctx.session_id)) => return false,
                    _ => {}
                }
                state.interop.projects.get(&ctx.session_id).cloned().flatten()
            };
            let app = Application(app);
            let Ok(config) = app.config().load() else { return false };
            let settings = config.project_tools(project.as_deref().unwrap_or_default());
            let disabled = omgui_mcp::session_disabled_tools(&settings);
            !interop_tool_disabled(&settings, &disabled, name)
        })
    }
    pub fn set_interop_host(&self, host: Arc<HttpHost>) { self.0.orchestration.state.locked().interop.host = Some(host); }
    pub fn has_interop_host(&self) -> bool { self.0.orchestration.state.locked().interop.host.is_some() }

    pub async fn ensure_interop_host(&self) -> omgui_util_api::error::Result<()> {
        self.start_orchestration();
        let _start = self.0.orchestration.host_start.lock().await;
        if !self.has_interop_host() {
            let host = HttpHost::start(vec![("loa".into(), self.interop_server())]).await
                .map_err(|error| omgui_util_api::error::err(Errc::Internal, error.to_string()))?;
            self.set_interop_host(Arc::new(host));
        }
        Ok(())
    }

    pub fn delegated_interop_tools(&self, harness: &str) -> Vec<ToolSpec> { self.0.orchestration.state.locked().interop.delegated_tools(harness) }

    pub fn interop_injects(&self, harness: &str) -> bool {
        self.adapter(harness).is_some_and(|adapter| adapter.interop_restriction().is_none())
            && self.config().load().is_ok_and(|config| config.interop.inject(harness))
    }

    pub(super) fn with_rust_resources<T>(&self, run: impl FnOnce(&mut Option<super::resources::Resources>) -> T) -> T {
        run(&mut self.0.orchestration.state.locked().interop.resources)
    }

    pub(crate) fn stage_lsp(&self, harness: &str, config: &mut SessionConfig) -> Option<Arc<super::Route>> {
        config.lsp_broker = None;
        if harness != omgui_harness_omp::HARNESS { return None; }
        let mut state = self.0.orchestration.state.locked();
        let interop = &mut state.interop;
        let resources = interop.resources.as_mut()?;
        let ctx = interop.callers.get(&config.session_id);
        let child = interop.live.get(&config.session_id).or_else(|| interop.idle.get(&config.session_id));
        resources.register(self, config, ctx, child)
    }

    pub fn register_interop_caller(&self, config: &mut SessionConfig, harness: &str, capabilities: &Capabilities, parent: Option<String>) {
        if self.interop_injects(harness) {
            self.0.orchestration.state.locked().interop.register(config, harness, capabilities, parent);
        }
    }

    pub fn prepare_interop(&self, harness: &str, config: &mut SessionConfig) {
        self.start_orchestration();
        let Some(adapter) = self.adapter(harness) else { return; };
        let parent = self.snapshot(&config.session_id).ok().and_then(|dom| dom.root()?.str_attr(attr::PARENT_SESSION).map(str::to_owned));
        self.prepare_interop_config(harness, &adapter.capabilities(), config, parent);
    }

    pub fn prepare_interop_config(&self, harness: &str, caps: &Capabilities, config: &mut SessionConfig, parent: Option<String>) {
        let Ok(settings) = self.config().load() else { return; };
        let project = settings.project_tools(config.project.as_deref().unwrap_or_default());
        let delegated = config.delegated_access.is_some();
        for name in if delegated { project.disabled_tools.clone().into_iter().collect() } else { omgui_mcp::session_disabled_tools(&project) } {
            if !config.disabled_tools.contains(&name) { config.disabled_tools.push(name); }
        }
        if let Some(access) = config.delegated_access {
            if matches!(harness, "claude-code" | "codex") && access != AccessLevel::Full {
                self.forget_interop_caller(&config.session_id);
                config.mcp_servers.clear();
                config.host_tools.clear();
                config.allowed_tools.clear();
                return;
            }
            config.delegated_commands = settings.interop.commands(harness);
            config.delegation_source_cwd = parent.as_deref().and_then(|parent|
                self.delegation_source_cwd(parent, access, &settings.interop));
        }
        if !settings.interop.inject(harness) || !(caps.host_tools || caps.mcp_servers)
            || self.adapter(harness).is_none_or(|adapter| adapter.interop_restriction().is_some())
        {
            return;
        }
        let mut state = self.0.orchestration.state.locked();
        state.interop.register(config, harness, caps, parent);
        let disabled = omgui_mcp::session_disabled_tools(&project);
        if !config.allowed_tools.is_empty() {
            config.allowed_tools.retain(|name| !interop_tool_disabled(&project, &disabled, name));
        }
        let use_mcp = state.interop.host.is_some() && (caps.mcp_servers
            || !delegated && harness == "omp" && caps.has(omgui_harness_api::Feature::McpPluginDirs));
        if caps.host_tools && !use_mcp {
            let mut tools = if delegated && state.interop.live.contains_key(&config.session_id) {
                state.interop.delegated_tools(harness)
            } else { state.interop.session_tools(harness) };
            tools.retain(|tool| !interop_tool_disabled(&project, &disabled, &tool.name));
            for tool in &mut tools {
                scope_interop_tool(tool, self, &config.session_id, config.project.clone());
            }
            config.host_tools.extend(tools);
        }
    }

    fn delegation_source_cwd(&self, parent: &str, access: AccessLevel, policy: &InteropSettings) -> Option<PathBuf> {
        let mut current = parent.to_owned();
        let mut seen = HashSet::new();
        while seen.insert(current.clone()) {
            let dom = self.snapshot(&current).ok()?;
            let root = dom.root()?;
            let harness = root.str_attr(attr::HARNESS)?;
            if root.attr(attr::DELEGATED_ACCESS).is_some() || root.attr(attr::PARENT_CALL).is_some() {
                if root.int_attr(attr::PARENT_CALL)? <= 0 { return None; }
                match harness {
                    "omp" => {}
                    "antigravity" | "claude-code" | "codex" if access != AccessLevel::ReadOnly && policy.inject(harness)
                        && root.attr(attr::DELEGATED_ACCESS).is_some() => {}
                    _ => return None,
                }
                current = root.str_attr(attr::PARENT_SESSION)?.to_owned();
            } else {
                if root.attr(attr::PARENT_SESSION).is_some() && root.attr(attr::FORKED_AT).is_none() { return None; }
                match harness {
                    "omp" => {}
                    "antigravity" | "claude-code" | "codex" if access != AccessLevel::ReadOnly
                        && policy.inject(harness) && policy.follows_caller_mode(harness) => {}
                    _ => return None,
                }
                let cwd = PathBuf::from(root.str_attr(attr::CWD)?);
                return cwd.is_absolute().then_some(cwd);
            }
        }
        None
    }

    pub fn forget_interop_caller(&self, id: &str) { self.0.orchestration.state.locked().interop.forget(id); }

    pub fn handle_interop(&self, request: Request) {
        self.start_orchestration();
        self.with_orchestration(|runtime| {
            let effects = super::handle(runtime, request, true);
            runtime.launch(effects);
        });
    }

    pub async fn interop(&self, session: impl Into<String>, operation: Operation) -> Option<Reply> {
        self.start_orchestration();
        self.0.orchestration.executor.get()?;
        let send = self.0.orchestration.state.locked().interop.send.clone();
        super::submit(send, session.into(), operation).await
    }

    pub async fn delegate(&self, parent: &str, request: Delegate) -> Outcome {
        match self.interop(parent, Operation::Delegate(request)).await {
            Some(Reply::Delegate(result)) => result,
            _ => Err("interop_busy"),
        }
    }

    pub fn answer_delegation_card(&self, id: &str, decision: NodeId, answer: &Answer) -> Option<Result<(), String>> {
        match self.try_orchestration(|runtime| {
            let id = SessionId::from(id);
            launch_review::answer_card(runtime, &id, decision, answer)
                .or_else(|| child_decisions::answer_card(runtime, &id, decision, answer))
                .or_else(|| jam::incidents::answer_card(runtime, &id, decision, answer))
        }) {
            Ok(result) => result,
            Err(error) => {
                let dom = self.snapshot(id).ok()?;
                let owned = dom.get(decision).and_then(|node| node.str_attr(attr::REQUEST_ID))
                    .is_some_and(|request| matches!(request, launch_review::REQUEST | child_decisions::QUESTION_REQUEST)
                        || request.starts_with(jam::incidents::REQUEST_PREFIX));
                owned.then_some(Err(error))
            }
        }
    }

    pub fn reserve_delegated_turn(&self, id: &str) -> Result<(), &'static str> {
        self.try_orchestration(|runtime| super::reserve_turn(runtime, id)).map_err(|_| "interop_disabled")?
    }
    pub fn begin_delegated_send(&self, id: &str) -> Option<DelegatedSend> { self.try_orchestration(|runtime| super::begin_send(runtime, id)).ok().flatten() }
    pub fn opens_delegated_turn(&self, send: &DelegatedSend, id: &str) -> bool { self.try_orchestration(|runtime| super::opens_current_turn(send, runtime, id)).unwrap_or(false) }
    pub fn starting_delegation(&self, id: &str) -> bool { self.0.orchestration.state.locked().interop.live.contains_key(id) }
    pub fn is_active_child(&self, parent: &str, child: &str) -> bool { self.try_orchestration(|runtime| super::is_active_child(runtime, parent, child)).unwrap_or(false) }
    pub fn detach_delegation(&self, parent: &str, child: &str) { self.with_orchestration(|runtime| { let effects = super::detach(runtime, parent, child); runtime.launch(effects); }); }
    pub fn cancel_delegation(&self, parent: &str, child: &str) { self.with_orchestration(|runtime| { let effects = super::cancel(runtime, parent, child); runtime.launch(effects); }); }
    pub(crate) fn close_delegations(&self, id: &str, writer: Option<&SessionWriter>) {
        self.with_orchestration(|runtime| {
            runtime.state.sent.remove(id);
            runtime.state.observed.remove(id);
            runtime.state.waiting_notice.remove(id);
            runtime.state.interop.forget(id);
            let effects = super::closing(runtime, id, writer);
            runtime.launch(effects);
        });
    }
    pub fn finish_delegation(&self, id: &str, status: JobStatus, text: String) {
        self.with_orchestration(|runtime| {
            let result = super::finish(runtime, id, status, text);
            let jam = if status == JobStatus::Error { jam::runner::send_failed(runtime, id) } else { Effects::none() };
            runtime.launch(Effects::batch([result, jam]));
        });
    }
    pub fn release_orchestration(&self, id: &str) { self.with_orchestration(|runtime| release(runtime, &SessionId::from(id))); }

    fn orchestration_closed(&self, session: &str) {
        self.with_orchestration(|runtime| {
            if self.binding(session).is_some() { return; }
            changed(runtime, &SessionId::from(session), Change::Closed);
        });
    }

    pub(super) fn observe_orchestration(&self, session: &str) { self.observe_revision(session, None); }

    fn observe_revision(&self, session: &str, revision: Option<u64>) {
        self.with_orchestration(|runtime| {
            let Some((writer, marker)) = self.orchestration_revision(session) else { return; };
            let cursor = match runtime.state.observed.get_mut(session) {
                Some(cursor) => cursor,
                None => runtime.state.observed.entry(session.to_owned()).or_insert_with(|| Cursor::new(&writer, &marker)),
            };
            let same_binding = Arc::ptr_eq(&cursor.revision, &marker);
            if same_binding {
                if revision.zip(cursor.seq).is_some_and(|(emitted, observed)| observed >= emitted) { return; }
            } else if cursor.writer.as_ptr() == Arc::as_ptr(&writer) {
                cursor.revision = marker;
            } else {
                *cursor = Cursor::new(&writer, &marker);
            }
            let first = cursor.seq.is_none();
            let Some(changes) = writer.with_dom(|dom| {
                let previous_seq = cursor.seq.replace(dom.seq());
                if same_binding && previous_seq == Some(dom.seq()) { return None; }
                let mut changes = Vec::new();
                if same_binding && previous_seq.is_some_and(|seq| seq >= cursor.revision.load(Ordering::Relaxed)) {
                    return Some(changes);
                }
                if first { changes.push(Change::Loaded); }
                let previous = cursor.turn;
                cursor.turn = None;
                for node in sessions::turns(dom) {
                    let open = node.is_open_turn();
                    cursor.turn = Some((node.id, open));
                    if first || previous.is_some_and(|(last, _)| node.id < last) { continue; }
                    let new = previous.is_none_or(|(last, _)| node.id > last);
                    if new { changes.push(Change::TurnStarted); }
                    if !open && (new || previous.is_some_and(|(_, was_open)| was_open))
                        && let Some(status) = node.str_attr(attr::STATUS).and_then(TurnStatus::parse)
                    {
                        changes.push(Change::TurnEnded { turn: node.id, status });
                    }
                }
                let previous = cursor.waiting.len();
                cursor.waiting.retain(|id| dom.get(*id).is_some_and(|node| node.is_waiting_decision()));
                let answered = cursor.waiting.len() != previous;
                for node in dom.waiting_decisions() {
                    if cursor.waiting.insert(node.id) {
                        changes.push(Change::DecisionWaiting(node.id));
                    }
                }
                if answered { changes.push(Change::DecisionAnswered); }
                Some(changes)
            }) else { return; };
            if let Some((turn, open)) = cursor.turn
                && runtime.state.sent.get(session).is_some_and(|previous| Some(turn) != *previous || !open)
            {
                runtime.state.sent.remove(session);
            }
            let id = SessionId::from(session);
            for change in changes { changed(runtime, &id, change); }
            if !first {
                let decisions = child_decisions::changed(runtime, session);
                runtime.launch(decisions);
            }
            release(runtime, &id);
        });
    }

    pub fn prepare_orchestrated_prompt(&self, id: &str, prompt: &mut Prompt) {
        self.start_orchestration();
        self.with_orchestration(|runtime| crate::extensions::prepare_send(runtime, &SessionId::from(id), prompt));
    }

    pub fn delegation_status(&self, parent: &str, child: &str) -> Result<serde_json::Value, &'static str> {
        self.try_orchestration(|runtime| {
            let config = self.config().load().ok();
            let access = super::caller_access(runtime, parent, config.as_ref())?;
            super::task_status(runtime, parent, child, access)
        }).map_err(|_| "interop_disabled")?
    }
}

fn changed(runtime: &mut Runtime<'_>, id: &SessionId, change: Change) {
    crate::extensions::changed(runtime, id, change);
    let decisions = if matches!(change, Change::Loaded) { child_decisions::changed(runtime, id.as_str()) } else { Effects::none() };
    runtime.state.interop.session_tools.notify();
    let effects = match change {
        Change::Loaded => super::finish_turn(runtime, id.as_str(), None),
        Change::TurnEnded { turn, .. } => super::finish_turn(runtime, id.as_str(), Some(turn)),
        Change::Closed => super::release_ready(runtime),
        Change::DecisionAnswered => return,
        _ => Effects::none(),
    };
    let jam = jam::changed(runtime, id, change);
    runtime.launch(Effects::batch([decisions, effects, jam]));
}

fn release(runtime: &mut Runtime<'_>, id: &SessionId) {
    crate::extensions::ready(runtime, id);
    let incident = jam::incidents::release(runtime, id);
    let result = super::release_ready(runtime);
    let notice = jam::release(runtime, id);
    let pings = jam::pings::release_blocked(runtime, id);
    runtime.launch(Effects::batch([incident, result, notice, pings]));
}

impl Application {
    pub fn track_orchestration_send(&self, id: &str) {
        self.with_orchestration(|runtime| sessions::mark_sent(runtime, id));
    }

    pub fn clear_orchestration_send(&self, id: &str) {
        self.with_orchestration(|runtime| { runtime.state.sent.remove(id); });
        self.release_orchestration(id);
    }

    pub fn shutdown_orchestration(&self) {
        self.with_orchestration(|runtime| {
            runtime.state.admission.stopped = true;
            if let Some(resources) = &mut runtime.state.interop.resources { resources.shutdown(); }
            crate::extensions::shutdown(runtime);
            jam::shutdown(runtime);
            runtime.state.admission.retain(|entry| matches!(entry, admission::Entry::Delegate { .. } | admission::Entry::Review(_)));
        });
    }

    pub fn delegation_ancestors(&self, session: &str) -> Result<Vec<String>, &'static str> {
        self.try_orchestration(|runtime| super::ancestors(runtime, session)).map_err(|_| "interop_disabled")?
    }

    pub(crate) fn delegation_launchers(&self, session: &str) -> Result<Vec<String>, &'static str> {
        self.try_orchestration(|runtime| super::launchers(runtime, session)).map_err(|_| "interop_disabled")?
    }
}

impl Application {
    pub(crate) fn forget_delegation_target(&self, id: &str) { self.0.orchestration.state.locked().targets.remove(id); }

    pub(crate) async fn probe_delegation_targets(&self, target: Option<&str>) -> bool {
        let _probe = self.0.orchestration.target_probe.lock().await;
        let Ok(config) = self.config().load() else { return false };
        let candidates = {
            let state = self.0.orchestration.state.locked();
            let adapters = self.0.adapters.read().unwrap_or_else(std::sync::PoisonError::into_inner);
            adapters.iter().filter(|(id, row)| target.is_none_or(|target| target == **id)
                && config.interop.target(id) && row.adapter.can_be_delegation_target()
                && state.targets.get(**id).is_none_or(|target| !target.is_current(&row.adapter)))
                .map(|(&id, row)| (id, row.adapter.clone())).collect::<Vec<_>>()
        };
        let availability = futures::future::join_all(candidates.into_iter().map(|(id, adapter)| async move {
            let availability = adapter.availability().await;
            (id, adapter, availability)
        })).await;
        let mut state = self.0.orchestration.state.locked();
        let mut complete = true;
        for (id, adapter, availability) in availability {
            if self.adapter(id).is_none_or(|current| !Arc::ptr_eq(&current, &adapter)) { continue; }
            if state.targets.get(id).is_some_and(|target| target.is_current(&adapter)) { continue; }
            if availability.status == AvailabilityStatus::Unknown {
                complete = false;
                continue;
            }
            state.targets.insert(id.to_owned(), TargetInfo {
                label: id.to_owned(),
                available: availability.is_ready(), executable: availability.executable,
                models: Vec::new(), adapter: Arc::downgrade(&adapter),
            });
        }
        complete
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_bus_api::NodeKey;
    use omgui_core_api::{DecisionStatus, Draft, ElementKind, PatchSink, Role, Value};
    use omgui_core_api::DecisionKind;
    use omgui_harness::testing::ScriptedAdapter;

    #[tokio::test]
    async fn delayed_text_event_observes_intervening_decisions_and_turn_end() {
        let dir = tempfile::tempdir().unwrap();
        let app = Application::open_local(dir.path().into(), NodeKey([1; 32]), "local".into()).unwrap();
        app.register_adapter(Arc::new(ScriptedAdapter::new("scripted")), &[]);
        let id = "stream";
        app.start("scripted", SessionConfig { session_id: id.into(), cwd: dir.path().into(), ..Default::default() }).await.unwrap();
        let writer = app.library().live(id).unwrap().writer;
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node;
        let message = writer.commit(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Role::Assistant)], "")).unwrap().node;
        app.observe_orchestration(id);
        let status = || app.try_orchestration(|runtime| child_decisions::status(runtime, id, None)).unwrap();
        let busy = || app.try_orchestration(|runtime| crate::delegation::session_tools::busy(runtime, id)).unwrap();
        let append = || {
            writer.commit(Draft::append(message, "more")).unwrap();
            writer.with_dom(Dom::seq)
        };
        let emitted = append();
        let attrs = [(attr::KIND, Value::from(DecisionKind::Question)), (attr::STATUS, DecisionStatus::Waiting.into())];
        let decision = writer.commit(Draft::insert(root, ElementKind::Decision, attrs, "Question")).unwrap().node;
        append();
        app.observe_revision(id, Some(emitted));
        assert_eq!(status()["status"], "waiting_for_input");

        app.track_orchestration_send(id);
        writer.commit(Draft::remove(decision)).unwrap();
        writer.commit(Draft::set(turn, attr::STATUS, TurnStatus::Done)).unwrap();
        app.observe_revision(id, Some(append()));
        assert_eq!(status()["status"], "working");
        assert!(!busy());

        app.track_orchestration_send(id);
        assert!(busy());
        app.observe_revision(id, Some(append()));
        assert!(!busy());
        app.shutdown().await.unwrap();
    }
}
