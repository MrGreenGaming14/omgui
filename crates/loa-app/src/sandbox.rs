//! `sandbox_task`: the tool from [`SandboxService`] every session on a host-tool harness gets, its runs and settings
//! in the Sandbox tab, and the peer side: running on peers that granted sandbox access and serving ours.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use futures::FutureExt;
use iced::widget::{button, column, container, row, scrollable, space, text_input, toggler};
use iced::{Alignment, Element, Fill, Subscription, Task};
use loa_bus::SessionId;
use loa_contracts::harness::SessionConfig;
use loa_contracts::tools::ToolSpec;
use loa_p2p::{AddedProtocol, Endpoint, Node, NodeSlot, PeerHandler, Stream};
use loa_sandbox::isolation::{apply_patch, backend_name};
use loa_sandbox::{Availability, Channel, OpenJournal, PROTOCOL, PeerLink, ProviderStatus, RunEntry, RunLog, RunState, SandboxConfig, SandboxEvent, SandboxKind, SandboxService, serve_stub};
use loa_trust::{Action, Resource};
use loa_util::error::{Context, Errc, Error};
use tokio::sync::broadcast;

use crate::app::{App, Message};
use crate::commands::Command;
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, pad_x, sp, text_size, width};
use crate::kit::widgets::{Field, Tab, badge, card, label, tab_strip, text_button};
use crate::live::{self, Change, PtrKey, Target, watch};
use crate::tools::ToolInfo;

const TAB: &str = "sandbox";
const SETTINGS_FILE: &str = "sandbox.json";
/// Version of [`PROTOCOL`] on the node.
const VERSION: u32 = 1;
/// What a peer's grant must cover to run a sandbox here.
const REQUIRED: (Resource, Action) = (Resource::Sandbox, Action::Exec);

#[derive(Clone, Debug)]
pub enum Msg {
    Event(SandboxEvent),
    Probed(Vec<ProviderStatus>),
    Refresh,
    Settings(bool),
    Select(u64),
    Apply(u64),
    Applied(u64, Result<(), String>),
    OpenWorker(String),
    Edit(&'static str, String),
    Network(bool),
    Save,
    PeerFailed(String, String),
}

struct Setting { kind: SandboxKind, field: Field, read: fn(&SandboxConfig) -> String, write: fn(&mut SandboxConfig, &str) }

const fn setting(kind: SandboxKind, key: &'static str, label: &'static str, placeholder: &'static str, read: fn(&SandboxConfig) -> String, write: fn(&mut SandboxConfig, &str)) -> Setting {
    Setting { kind, field: Field { key, label, placeholder }, read, write }
}

/// The settings form, in provider order. The VM ones show with `sandbox-vm`, and are kept without it.
const SETTINGS: [Setting; 6] = [
    setting(SandboxKind::Docker, "docker.image", "Default image", "debian:stable-slim", |c| c.docker_image.clone(), |c, v| {
        c.docker_image = if v.trim().is_empty() { SandboxConfig::default().docker_image } else { v.trim().to_owned() }
    }),
    setting(SandboxKind::Firecracker, "firecracker.kernel", "Guest kernel", "/path/to/vmlinux", |c| shown(&c.firecracker_kernel), |c, v| c.firecracker_kernel = path(v)),
    setting(SandboxKind::Firecracker, "firecracker.rootfs", "Root filesystem", "/path/to/rootfs.ext4", |c| shown(&c.firecracker_rootfs), |c, v| c.firecracker_rootfs = path(v)),
    setting(SandboxKind::Vm, "vm.disk", "Disk image", "/path/to/disk.img", |c| shown(&c.vm_disk), |c, v| c.vm_disk = path(v)),
    setting(SandboxKind::Vm, "vm.kernel", "Kernel (optional)", "boot from the disk", |c| shown(&c.vm_kernel), |c, v| c.vm_kernel = path(v)),
    // Hosts separated by commas or spaces.
    setting(SandboxKind::Ssh, "ssh.hosts", "Hosts", "the hosts of ~/.ssh/config", |c| c.ssh_hosts.join(", "), |c, v| {
        c.ssh_hosts = v.split([',', ' ']).filter(|host| !host.is_empty()).map(str::to_owned).collect()
    }),
];
const PROVIDERS: [(SandboxKind, &str); 6] = [(SandboxKind::Local, "Local"), (SandboxKind::Docker, "Docker"), (SandboxKind::Firecracker, "Firecracker"), (SandboxKind::Vm, "VM (qemu)"), (SandboxKind::Ssh, "SSH host"), (SandboxKind::Peer, "Peer")];
pub fn kind_label(kind: SandboxKind) -> &'static str { PROVIDERS.iter().find(|(k, _)| *k == kind).map_or("", |(_, name)| name) }
fn shown(path: &Option<PathBuf>) -> String { path.as_ref().map(|path| path.display().to_string()).unwrap_or_default() }
fn path(text: &str) -> Option<PathBuf> { Some(text.trim()).filter(|text| !text.is_empty()).map(PathBuf::from) }
struct Draft { values: BTreeMap<&'static str, String>, network: bool }

impl Draft {
    fn of(config: &SandboxConfig) -> Self { Self { values: SETTINGS.iter().map(|s| (s.field.key, (s.read)(config))).collect(), network: config.docker_network } }
    fn config(&self) -> SandboxConfig {
        let mut config = SandboxConfig { docker_network: self.network, ..SandboxConfig::default() };
        SETTINGS.iter().for_each(|setting| (setting.write)(&mut config, &self.values[setting.field.key]));
        config
    }
}

pub struct State {
    service: SandboxService,
    /// Kept to subscribe the run feed and the failures of peers' runs on this device from.
    events: Arc<broadcast::Receiver<SandboxEvent>>,
    served: Arc<broadcast::Receiver<(String, String)>>,
    runs: RunLog,
    statuses: Option<Vec<ProviderStatus>>,
    probing: bool,
    settings_shown: bool,
    selected: Option<u64>,
    applying: Option<u64>,
    draft: Draft,
    file: PathBuf,
}

impl Default for State {
    /// A service whose workers can't be journaled yet; [`boot`] replaces it.
    fn default() -> Self {
        let journal: OpenJournal = Arc::new(|_: &str| Err(Error::new(Errc::Unsupported, "the sandbox is not set up yet")));
        Self::new(SandboxService::new(SandboxConfig::default(), journal), Arc::new(broadcast::channel(1).1), PathBuf::new())
    }
}

impl State {
    fn new(service: SandboxService, served: Arc<broadcast::Receiver<(String, String)>>, file: PathBuf) -> Self {
        let (events, draft) = (Arc::new(service.subscribe()), Draft::of(service.config()));
        Self { service, events, served, runs: RunLog::default(), statuses: None, probing: false, settings_shown: false, selected: None, applying: None, draft, file }
    }
}

fn peer_link(slot: NodeSlot) -> PeerLink {
    let peers = slot.clone();
    PeerLink {
        peers: Box::new(move || {
            let node = peers.get().filter(|node| matches!(node.status().endpoint, Endpoint::Listening { .. }))?;
            let named = |key: &loa_p2p::NodeId| {
                let (key, name) = (key.to_string(), node.peer_name(key));
                let name = (name != key).then_some(name);
                (key, name)
            };
            Some(node.granting_peers(&REQUIRED).iter().map(named).collect())
        }),
        open: Box::new(move |peer| {
            let slot = slot.clone();
            async move {
                let node = slot.get().ok_or_else(|| Error::new(Errc::Closed, "peer networking is not running"))?;
                let Stream { send, recv } = node.open_stream(Node::parse_key(&peer)?, PROTOCOL, VERSION).await?;
                Ok(Channel { reader: Box::new(recv), writer: Box::new(send) })
            }
            .boxed()
        }),
    }
}

fn serve(stub: Option<PathBuf>, failures: broadcast::Sender<(String, String)>) -> PeerHandler {
    Arc::new(move |peer: loa_p2p::NodeId, stream: Stream| {
        let (stub, failures) = (stub.clone(), failures.clone());
        async move {
            let channel = Channel { reader: Box::new(stream.recv), writer: Box::new(stream.send) };
            let result = match &stub {
                Some(stub) => serve_stub(channel, stub).await,
                None => Err(Error::new(Errc::NotFound, "loa-sandbox-stub is not installed here")),
            };
            if let Err(error) = result { let _ = failures.send((peer.to_string(), error.to_string())); }
        }
        .boxed()
    })
}

pub const COMMANDS: &[Command] = &[
    Command::new("sandbox.refresh", "Recheck sandbox availability", "Sandbox", |app, _| Task::batch([show_settings(app), probe(app)])),
    Command::new("sandbox.settings", "Sandbox settings", "Sandbox", |app, _| show_settings(app)),
];

pub fn boot(app: &mut App) -> Task<Message> {
    let file = app.services.dirs.data.join(SETTINGS_FILE);
    let config = SandboxConfig::load(&file).unwrap_or_else(|error| {
        app.notify(format!("Can't read the sandbox settings {}: {error}; using the defaults", file.display()));
        SandboxConfig::default()
    });
    // Worker sessions live in the app's library, so they are journaled, listed and opened like any other.
    let library = Arc::clone(&app.services.library);
    let journal: OpenJournal = Arc::new(move |id: &str| -> loa_util::error::Result<Arc<dyn loa_core::PatchSink>> {
        let live = library.create(id).with_context(|| format!("can't create the worker session {id}"))?;
        Ok(live.writer as Arc<dyn loa_core::PatchSink>)
    });
    let service = SandboxService::new(config, journal).with_peers(Arc::new(peer_link(app.services.peer.clone())));
    let (failures, served) = broadcast::channel(16);
    let handler = serve(service.stub().map(PathBuf::from), failures);
    app.services.peer.add_protocol(AddedProtocol { name: PROTOCOL, version: VERSION, required: REQUIRED, handler });
    app.sandbox = State::new(service, Arc::new(served), file);
    probe(app)
}

fn probe(app: &mut App) -> Task<Message> {
    app.sandbox.probing = true;
    Task::perform(app.sandbox.service.probe(), |statuses| Message::Sandbox(Msg::Probed(statuses)))
}

fn show_settings(app: &mut App) -> Task<Message> {
    app.sandbox.settings_shown = true;
    crate::shell::open_tab(app, TAB)
}

pub fn tool_info(app: &App) -> ToolInfo {
    let description = format!("Runs a task as a worker agent inside a sandbox; its model calls stay on this machine. With isolation it works on a {} checkout and returns a patch.", backend_name());
    ToolInfo { details: app.sandbox.statuses.clone().unwrap_or_default(), ..ToolInfo::new(loa_sandbox::TOOL, description) }
}

fn event(app: &mut App, event: SandboxEvent) -> Task<Message> {
    let ended = match &event {
        SandboxEvent::Started(_) => None,
        SandboxEvent::Finished { run, .. } | SandboxEvent::Failed { run, .. } => Some(*run),
    };
    app.sandbox.runs.record(event);
    let Some(entry) = ended.and_then(|run| app.sandbox.runs.get(run)) else { return Task::none() };
    let (run, worker, patch, parent) = (entry.run.run, entry.run.worker.clone(), entry.pending_patch().is_some(), entry.run.parent.clone());
    // The worker is done: release its journal unless the user opened it.
    if app.live.get(&worker).is_none() && let Err(error) = app.services.library.close(&worker) { app.notify(format!("Can't close the worker session {worker}: {error}")); }
    if !patch || !app.live.is_active(&parent) { return Task::none() }
    (app.sandbox.settings_shown, app.sandbox.selected) = (false, Some(run));
    crate::shell::open_tab(app, TAB)
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let state = &mut app.sandbox;
    match msg {
        Msg::Event(e) => return event(app, e),
        Msg::Probed(statuses) => (state.probing, state.statuses) = (false, Some(statuses)),
        Msg::Refresh => return probe(app),
        Msg::Settings(shown) => state.settings_shown = shown,
        Msg::Select(run) => state.selected = Some(run),
        Msg::Apply(run) => {
            let Some(entry) = state.runs.get(run) else { return Task::none() };
            let Some(patch) = entry.pending_patch() else {
                app.notify("This run has no patch left to apply");
                return Task::none();
            };
            let (workspace, patch) = (entry.run.workspace.clone(), patch.as_bytes().to_vec());
            state.applying = Some(run);
            let apply = async move { tokio::task::spawn_blocking(move || apply_patch(&workspace, &patch)).await.map_err(Error::from).and_then(|r| r).map_err(|e| e.to_string()) };
            return Task::perform(apply, move |result| Message::Sandbox(Msg::Applied(run, result)));
        }
        Msg::Applied(run, result) => {
            state.applying = None;
            if app.report("Can't apply the sandbox patch", result).is_some() {
                app.sandbox.runs.mark_applied(run);
                if let Some(workspace) = app.sandbox.runs.get(run).map(|entry| entry.run.workspace.display().to_string()) {
                    app.notify(format!("Applied the sandbox patch to {workspace}"));
                }
            }
        }
        Msg::OpenWorker(worker) => return live::open(app, SessionId::from(worker.as_str())),
        Msg::Edit(key, value) => { if let Some(slot) = state.draft.values.get_mut(key) { *slot = value } }
        Msg::Network(network) => state.draft.network = network,
        Msg::Save => {
            let config = state.draft.config();
            if let Err(error) = config.save(&state.file) {
                let notice = format!("Can't save the sandbox settings {}: {error}", state.file.display());
                app.notify(notice);
                return Task::none();
            }
            state.draft = Draft::of(&config);
            state.service.set_config(config);
            app.notify("Sandbox settings saved; new sessions use them");
            return probe(app);
        }
        Msg::PeerFailed(peer, error) => app.notify(format!("A sandbox run for peer {peer} failed on this device: {error}")),
    }
    Task::none()
}

pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    // The patch shown belongs to the session the user just left.
    let state = &mut app.sandbox;
    if let Change::Activated(Some(id)) = change && state.selected.and_then(|run| state.runs.get(run)).is_none_or(|entry| entry.run.parent != id.as_str()) { state.selected = None; }
    Task::none()
}

pub fn host_tools(app: &App, target: &Target<'_>) -> Vec<ToolSpec> {
    // The worker runs on the session's harness, through its host tools, with the session's settings.
    let Some(adapter) = target.capabilities.host_tools.then(|| app.services.harnesses.adapter(target.harness)).flatten() else { return Vec::new() };
    let session = app.live.get(target.session.as_str());
    let attr = |name| session.and_then(|s| s.dom.root()?.str_attr(name).map(str::to_owned));
    let template = SessionConfig {
        session_id: target.session.to_string(),
        node: app.services.node.key.clone(),
        cwd: attr(loa_core::attr::CWD).map_or_else(|| app.live.cwd.clone(), PathBuf::from),
        project: attr(loa_core::attr::PROJECT).or_else(|| app.live.project.clone()),
        executable: app.services.harnesses.get(target.harness).and_then(|h| h.executable.clone()),
        approval_mode: app.live.access.clone(),
        ..SessionConfig::default()
    };
    app.sandbox.service.host_tool(adapter, &template).into_iter().collect()
}

pub fn subscription(app: &App) -> Subscription<Message> {
    let (events, served) = (Arc::clone(&app.sandbox.events), Arc::clone(&app.sandbox.served));
    Subscription::batch([
        watch(PtrKey(&app.sandbox.events), move || events.resubscribe(), |event| event.ok().map(|e| Message::Sandbox(Msg::Event(e)))),
        watch(PtrKey(&app.sandbox.served), move || served.resubscribe(), |failure| failure.ok().map(|(peer, error)| Message::Sandbox(Msg::PeerFailed(peer, error)))),
    ])
}

pub fn view_tab<'a>(app: &'a App, id: &str) -> Option<Element<'a, Message>> {
    if id != TAB { return None }
    let s = &app.sandbox;
    let tab = |label, settings: bool| Tab { label, icon: None, active: s.settings_shown == settings, on: Message::Sandbox(Msg::Settings(settings)), id: None, trailing: None };
    let running = s.runs.running();
    let running = (running > 0).then(|| badge(format!("{running} running"), Tone::Normal));
    let header = row![tab_strip([tab("Runs", false), tab("Settings", true)])].push(running).spacing(sp(Sp::Xs)).align_y(Alignment::Center);
    let body = if s.settings_shown { settings_view(s) } else { runs_view(app) };
    Some(column![container(header).padding([sp(Sp::S), sp(Sp::M)]), body].height(Fill).into())
}

fn runs_view(app: &App) -> Element<'_, Message> {
    let s = &app.sandbox;
    if s.runs.entries().is_empty() { return container(label(empty_text(s), T::Label, Tone::Muted)).padding([sp(Sp::Xs), sp(Sp::M)]).width(Fill).into() }
    let rows = s.runs.entries().iter().rev().map(|entry| run_row(app, entry));
    let list = container(scrollable(column(rows).padding(pad_x(Sp::S)))).max_height(width(LayoutRole::ListWidth) * 0.6);
    let selected = s.selected.and_then(|run| s.runs.get(run));
    let patch = selected.and_then(|entry| match &entry.state {
        RunState::Finished { patch: Some(patch), .. } if !patch.is_empty() => {
            let body = scrollable(container(crate::panels::diff::patch_view(patch, usize::MAX)).padding(sp(Sp::S))).style(style::scrollbar(false)).width(Fill).height(Fill);
            Some(container(body).padding(pad_x(Sp::S)).height(Fill))
        }
        _ => None,
    });
    column![list].push(selected.map(|entry| detail(s, entry))).push(patch).spacing(sp(Sp::S)).height(Fill).into()
}

fn empty_text(s: &State) -> String {
    let Some(statuses) = &s.statuses else { return "Checking which sandboxes this machine can run…".into() };
    let ready: Vec<_> = statuses.iter().filter(|status| status.availability == Availability::Ready).map(|status| kind_label(status.kind)).collect();
    if ready.is_empty() { "No sandbox provider can run on this machine, so sessions don't get sandbox_task. The Tools tab and the settings say what each one needs.".into() } else {
        format!("No sandbox_task runs yet. Sessions on harnesses with host tools can call it; ready here: {}.", ready.join(", "))
    }
}

fn run_row<'a>(app: &'a App, entry: &'a RunEntry) -> Element<'a, Message> {
    let run = &entry.run;
    let (icon, tone, summary) = match &entry.state {
        RunState::Running => (Icon::CircleDot, Tone::Accent, "Running…".to_owned()),
        RunState::Failed(_) => (Icon::TriangleAlert, Tone::Danger, "Failed".to_owned()),
        RunState::Finished { files, applied, patch, .. } => {
            let summary = match (patch, files.len()) {
                (None, _) => "Done in the workspace".to_owned(),
                (Some(_), 0) => "Done, no changes".to_owned(),
                (Some(_), count) => {
                    let (added, removed): (usize, usize) = (files.iter().map(|file| file.added).sum(), files.iter().map(|file| file.removed).sum());
                    let state = if *applied { "applied" } else { "patch" };
                    format!("+{added} −{removed} · {count} {} · {state}", if count == 1 { "file" } else { "files" })
                }
            };
            (Icon::Check, Tone::Ok, summary)
        }
    };
    let session = app.live.get(&run.parent).and_then(|session| session.summary()).map_or_else(|| run.parent.clone(), |summary| summary.title);
    let title = row![tinted(icon, T::Body, tone), badge(kind_label(run.kind), Tone::Normal), label(loa_util::text::first_line(&run.task, 72), T::Label, Tone::Normal)];
    let content = column![title.spacing(sp(Sp::S)).align_y(Alignment::Center), label(format!("{summary} · {session}"), T::Caption, Tone::Muted)];
    let selected = app.sandbox.selected == Some(run.run);
    button(content).width(Fill).padding([sp(Sp::Xs), sp(Sp::S)]).style(style::button(ButtonKind::Row { selected })).on_press(Message::Sandbox(Msg::Select(run.run))).into()
}

fn detail<'a>(s: &'a State, entry: &'a RunEntry) -> Element<'a, Message> {
    let run = &entry.run;
    let isolation = if run.isolated { format!("isolated {} checkout of", backend_name()) } else { "directly in".into() };
    let place = label(format!("{} sandbox, {isolation} {}", kind_label(run.kind), run.workspace.display()), T::Mono, Tone::Muted);
    let outcome = match &entry.state {
        RunState::Running => None,
        RunState::Failed(error) => Some(label(error.as_str(), T::Label, Tone::Danger)),
        RunState::Finished { final_message, .. } => final_message.as_deref().filter(|message| !message.trim().is_empty()).map(|message| label(message, T::Label, Tone::Muted)),
    };
    let applying = s.applying == Some(run.run);
    let patch = match &entry.state {
        RunState::Finished { applied: true, .. } => Some(label("Patch applied", T::Label, Tone::Ok).into()),
        _ if entry.pending_patch().is_some() => Some(text_button(if applying { "Applying…" } else { "Apply patch" }, ButtonKind::Secondary, (!applying).then_some(Message::Sandbox(Msg::Apply(run.run))))),
        _ => None,
    };
    let actions = row![].push(patch).push(text_button("Open worker session", ButtonKind::Secondary, Some(Message::Sandbox(Msg::OpenWorker(run.worker.clone())))));
    let body = column![label(run.task.as_str(), T::Label, Tone::Normal), place].push(outcome).push(actions.spacing(sp(Sp::Xs)).align_y(Alignment::Center));
    card(body.spacing(sp(Sp::Xs))).width(Fill).into()
}

fn settings_view(s: &State) -> Element<'_, Message> {
    let sections = PROVIDERS.iter().filter(|(kind, _)| cfg!(feature = "sandbox-vm") || !matches!(kind, SandboxKind::Firecracker | SandboxKind::Vm)).map(|&(kind, _)| {
        let fields = SETTINGS.iter().filter(|setting| setting.kind == kind).map(|setting| {
            let Field { key, label: title, placeholder } = setting.field;
            let name = container(label(title, T::Label, Tone::Muted)).width(width(LayoutRole::LabelColumn));
            let input = text_input(placeholder, &s.draft.values[key]).on_input(move |v| Message::Sandbox(Msg::Edit(key, v))).on_submit(Message::Sandbox(Msg::Save)).style(style::input).padding(sp(Sp::S));
            row![name, input].spacing(sp(Sp::M)).align_y(Alignment::Center).into()
        });
        let network = (kind == SandboxKind::Docker).then(|| toggler(s.draft.network).label("Containers may use the network").text_size(text_size(T::Label)).on_toggle(|on| Message::Sandbox(Msg::Network(on))));
        provider(s, kind, column(fields).push(network).spacing(sp(Sp::S)))
    });
    let changed = s.draft.config() != *s.service.config();
    let recheck = text_button(if s.probing { "Checking…" } else { "Recheck" }, ButtonKind::Secondary, (!s.probing).then_some(Message::Sandbox(Msg::Refresh)));
    let actions = row![space::horizontal(), recheck, text_button("Save", ButtonKind::Secondary, changed.then_some(Message::Sandbox(Msg::Save)))].spacing(sp(Sp::Xs));
    scrollable(column(sections).push(actions).spacing(sp(Sp::S)).padding(pad_x(Sp::M))).height(Fill).into()
}

fn provider<'a>(s: &'a State, kind: SandboxKind, settings: iced::widget::Column<'a, Message>) -> Element<'a, Message> {
    let status = s.statuses.iter().flatten().find(|status| status.kind == kind);
    let (icon, tone, word) = match status.map(|status| status.availability) {
        None => (Icon::CircleDot, Tone::Muted, "Checking…"),
        Some(Availability::Ready) => (Icon::Check, Tone::Ok, "Ready"),
        Some(Availability::NotConfigured) => (Icon::CircleDot, Tone::Muted, "Not configured"),
        Some(Availability::Unavailable) => (Icon::TriangleAlert, Tone::Danger, "Unavailable"),
    };
    let title = row![tinted(icon, T::Body, tone), label(kind_label(kind), T::Body, Tone::Normal), label(word, T::Label, tone)].spacing(sp(Sp::S)).align_y(Alignment::Center);
    let detail = status.map(|status| label(status.detail.as_str(), T::Caption, Tone::Muted));
    container(column![title].push(detail).push(settings).spacing(sp(Sp::Xs))).padding(sp(Sp::M)).width(Fill).style(style::container(Surface::Card)).into()
}

#[cfg(test)]
mod tests {
    use super::{Draft, SandboxConfig};

    #[test]
    fn sandbox_settings_stay_readable_after_edits() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sandbox.json");
        let mut draft = Draft::of(&SandboxConfig::default());
        for (key, value) in [("ssh.hosts", "a, b c"), ("docker.image", " "), ("vm.disk", "/disk.img")] { *draft.values.get_mut(key).unwrap() = value.into(); }
        let config = draft.config();
        config.save(&file).unwrap();
        let saved = SandboxConfig::load(&file).unwrap();
        assert_eq!(saved, config);
        assert_eq!(saved.ssh_hosts, ["a", "b", "c"]);
        assert_eq!(saved.vm_disk, Some("/disk.img".into()));
        assert_eq!(saved.docker_image, SandboxConfig::default().docker_image);
    }
}
