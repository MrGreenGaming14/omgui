mod panel;

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;

use iced::widget::{button, column, container, row, scrollable, text_editor};
use iced::{Alignment, Element, Fill, Subscription, Task};
use omgui_bus::SessionId;
use omgui_contracts::harness::{Answer, Prompt};
use omgui_p2p::{Endpoint, FolderEntry, Node, NodeConfig, NodeEvent, RemoteView};
use omgui_settings::app::{Relay, TailscaleMode, TailscaleSettings};
use omgui_trust::{GrantId, Resource};
use omgui_util::error::{Errc, Error, Result};

use crate::app::{App, Message};
use crate::commands::Command;
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Tone};
use crate::kit::text::format_bytes;
use crate::kit::theme::{LayoutRole, SpaceRole, TextRole, sp, text_size as ts, tokens, width};
use crate::kit::widgets::{card, icon_button, label, text_button};
use crate::sessions::{self, Change};
use crate::shell;
use crate::watch::watch;
use crate::decisions;
use panel::{Confirm, Edit, Panel, TailscaleForm};

const TAB: &str = "peers";
const SCREEN: &str = "peers";

type Answered<T> = std::result::Result<T, String>;

#[derive(Clone, Debug)]
pub enum Msg {
    Started(Answered<()>),
    Node(NodeEvent),
    Done(Answered<Outcome>),
    Resources(Vec<(Resource, String)>),
    Stopped,
    Edit(Edit),
    AddPeer,
    AddNearby(String),
    Copy(String),
    Confirm,
    SaveRename,
    SubmitGrant,
    RenewGrant(String),
    Check,
    ScanTailnet,
    TailscaleMode(TailscaleMode),
    TailscaleSaveSettings,
    TailscaleOpenAuthUrl(String),
    TailscaleCopyAuthUrl(String),
    TailscaleSubmitAuthKey,
    TailscaleLogout,
    TailscaleApplied(u64, Answered<()>),
    OpenRemote { peer: String, session: String },
    ForkRemote { peer: String, session: String },
    Browse { peer: String, folder: String },
    Enter(String),
    Crumb(usize),
    Refresh,
    Listed(String, Answered<Vec<FolderEntry>>),
    OpenFile(String),
    Opened(String, Answered<Vec<u8>>),
    EditFile(text_editor::Action),
    Save,
    Saved(String, Answered<()>),
    CloseFile,
    CloseFolder,
}

impl crate::app::FeatureMsg for Msg {
    fn update(self, app: &mut crate::app::App) -> iced::Task<crate::app::Message> { update(app, self) }
}


#[derive(Clone, Debug)]
pub enum Outcome {
    Done,
    Notice(String),
    Opened(Arc<RemoteView>),
    Forked(String),
    Folder { peer: String, folder: String, entries: Vec<FolderEntry>, can_write: bool },
}

#[derive(Default)]
pub struct State {
    panel: Panel,
    generation: u64,
    folder: Option<Browser>,
}

/// Reaches this feature's state in [`App`](crate::app::App).
pub trait StateAccess {
    fn peers(&self) -> &State;
    fn peers_mut(&mut self) -> &mut State;
}

impl StateAccess for crate::app::App {
    fn peers(&self) -> &State { self.state() }
    fn peers_mut(&mut self) -> &mut State { self.state_mut() }
}


enum Preview {
    Text(text_editor::Content),
    Binary(usize),
}

struct OpenFile {
    path: String,
    preview: Preview,
    dirty: bool,
    saving: bool,
}

struct Browser {
    peer: String,
    peer_name: String,
    folder: String,
    path: String,
    entries: Vec<FolderEntry>,
    can_write: bool,
    file: Option<OpenFile>,
    loading: bool,
}

fn own(msg: Msg) -> Message { Message::from(msg) }

pub const COMMANDS: &[Command] = &[
    Command::new("peers.copy_key", "Copy this node's key", "Peers", |app, _| {
        app.notify("Key copied");
        iced::clipboard::write(app.services.node.key.clone())
    }),
    Command::new("peers.refresh", "Check peers now", "Peers", |app, _| update(app, Msg::Check)),
    Command::new("peers.scan_tailnet", "Scan the tailnet for nodes", "Peers", |app, _| update(app, Msg::ScanTailnet)),
    Command::new("peers.restart", "Restart the peer endpoint with the network settings", "Peers", |app, _| restart(app)),
];

pub fn boot(app: &mut App) -> Task<Message> { open_node(app) }

fn node_config(app: &mut App) -> NodeConfig {
    let network = app.read_config("network settings, using the defaults").unwrap_or_default().network;
    let mut config = NodeConfig::new(omgui_p2p::data_dir(&app.services.dirs.data), app.services.node.label.clone(), env!("CARGO_PKG_VERSION"));
    config.bind = SocketAddr::from((Ipv4Addr::UNSPECIFIED, network.port));
    if let Relay::Url(_) = &network.relay {
        app.notify("Self-hosted relays are no longer used; peers connect directly (QUIC, TCP fallback)");
    }
    config.netd = app.services.netd.clone();
    config.mdns = network.discovery.mdns;
    config.tailscale = network.effective_tailscale();
    app.peers_mut().panel.tailscale = TailscaleForm::new(config.tailscale.clone());
    config
}


fn open_node(app: &mut App) -> Task<Message> {
    app.peers_mut().generation += 1;
    let config = node_config(app);
    let s = &app.services;
    match Node::open(config, &s.node.identity, s.node.key_source.clone(), Arc::clone(&s.library), Arc::clone(&s.node.grants)) {
        Ok(node) => {
            s.peer.set(Some(node.clone()));
            sync(app);
            Task::batch([Task::perform(async move { node.start().await.map_err(|e| e.to_string()) }, |r| own(Msg::Started(r))), resources(app)])
        }
        Err(error) => {
            s.peer.set(None);
            app.notify(format!("The peer node can't open its stores: {error}"));
            sync(app);
            Task::none()
        }
    }
}

pub fn nodes(app: &App) -> Vec<NodeStatus> {
    let local = &app.services.node;
    let data = &app.peers().panel.data;
    let running = app.services.peer.get().is_some();
    let online = running && data.status.as_ref().is_some_and(|s| matches!(s.endpoint, Endpoint::Listening { .. }));
    let mut nodes = vec![NodeStatus { key: local.key.clone(), name: local.label.clone(), online, local: true }];
    if running {
        nodes.extend(data.peers.iter().map(|peer| NodeStatus { key: peer.key.to_string(), name: data.peer_name(peer.key), online: peer.online, local: false }));
    }
    nodes
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeStatus {
    pub key: String,
    pub name: String,
    pub online: bool,
    pub local: bool,
}

pub fn name(app: &App, key: &str) -> String {
    let local = &app.services.node;
    if key == local.key && !local.label.is_empty() {
        return local.label.clone();
    }
    Node::parse_key(key).map_or_else(|_| key.to_owned(), |key| app.services.peer.get().map_or_else(|| key.fmt_short(), |node| node.peer_name(&key)))
}

pub fn node(app: &App, key: &str) -> NodeStatus {
    nodes(app).into_iter().find(|n| n.key == key).unwrap_or_else(|| NodeStatus { key: key.to_owned(), name: name(app, key), online: false, local: false })
}

fn sync(app: &mut App) {
    if let Some(node) = app.services.peer.get() {
        app.peers_mut().panel.refresh(&node, omgui_util::time::now_ms());
    }
    let shared = std::mem::take(&mut app.peers_mut().panel.data.remote);
    sessions::remote::list(app, &shared);
    app.peers_mut().panel.data.remote = shared;
}

fn resources(app: &mut App) -> Task<Message> {
    if app.services.peer.get().is_none() {
        return Task::none();
    }
    let hosts: Vec<String> = crate::tools::hosts(app).cloned().collect();
    let mcp = app.services.node.mcp.clone();
    Task::perform(async move {
        let labelled = |resource: Resource| { let label = omgui_p2p::resource_label(&resource); (resource, label) };
        let mut resources: Vec<(Resource, String)> = hosts.into_iter().map(|host| labelled(Resource::Ssh { host })).collect();
        for spec in mcp.specs() {
            for (uri, _) in mcp.surfaces(&spec.name).await.unwrap_or_default() {
                resources.push(labelled(Resource::Surface { uri: uri.to_string() }));
            }
        }
        resources
    }, |r| own(Msg::Resources(r)))
}

fn call<F: Future<Output = Result<Outcome>> + Send + 'static>(app: &mut App, work: impl FnOnce(Node) -> F) -> Task<Message> {
    let Some(node) = app.services.peer.get() else {
        app.notify("The peer node isn't running; see the notice from startup");
        return Task::none();
    };
    let work = work(node);
    Task::perform(async move { work.await.map_err(|e| e.to_string()) }, |r| own(Msg::Done(r)))
}

fn done(app: &mut App, outcome: Outcome) -> Task<Message> {
    let mut task = Task::none();
    match outcome {
        Outcome::Done => {}
        Outcome::Notice(notice) => app.notify(notice),
        Outcome::Opened(view) => {
            let name = app.peers().panel.data.peer_name(view.peer());
            app.peers_mut().folder = None;
            task = sessions::remote::opened(app, view, name);
        }
        Outcome::Forked(id) => {
            task = crate::shell::sidebar::open_session(app, id);
            app.notify("Forked into a session on this node; it runs on this node's harness and keys");
        }
        Outcome::Folder { peer, folder, entries, can_write } => {
            let peer_name = name(app, &peer);
            app.peers_mut().folder = Some(Browser { peer, peer_name, folder, path: String::new(), entries, can_write, file: None, loading: false });
            task = Task::batch([sessions::remote::close(app), shell::show_screen(app, SCREEN)]);
        }
    }
    sync(app);
    task
}

fn node_event(app: &mut App, event: NodeEvent) -> Task<Message> {
    match event {
        NodeEvent::Changed | NodeEvent::TailscaleChanged => {
            sync(app);
            Task::none()
        }
        NodeEvent::PromptRequested { peer, session, text } => {
            let opened = crate::shell::sidebar::open_session(app, session.clone());
            let notice = format!("{} sent a prompt to this session", app.peers().panel.data.peer_name(peer));
            let sent = sessions::send(app, SessionId::from(session), Prompt { text, by: peer.to_string(), ..Default::default() });
            app.notify(notice);
            Task::batch([opened, sent])
        }
        NodeEvent::AnswerRequested { peer, session, decision, values, reason } => {
            decisions::answer(app, SessionId::from(session), decision, Answer { values, reason, by: peer.to_string() })
        }
    }
}

fn restart(app: &mut App) -> Task<Message> {
    app.peers_mut().folder = None;
    let closed = sessions::remote::close(app);
    let stopped = match app.services.peer.get() {
        Some(node) => Task::perform(async move { node.stop().await }, |()| own(Msg::Stopped)),
        None => Task::done(own(Msg::Stopped)),
    };
    app.services.peer.set(None);
    Task::batch([closed, shell::close_screen(app, SCREEN), stopped])
}

fn open_remote(app: &mut App, peer: String, session: String) -> Task<Message> {
    call(app, |node| async move { Ok(Outcome::Opened(Arc::new(node.open_remote(&peer, &session).await?))) })
}

pub fn open_recent(app: &mut App, id: String) -> Task<Message> {
    let Some((peer, session)) = sessions::remote::split(&id) else { return Task::none() };
    if let Some(task) = sessions::remote::show(app, &id) {
        app.peers_mut().folder = None;
        return task;
    }
    open_remote(app, peer.to_owned(), session.to_owned())
}

pub fn open(app: &mut App) -> Task<Message> {
    let tab = shell::open_tab(app, TAB);
    Task::batch([tab, refresh(app)])
}

pub fn refresh(app: &mut App) -> Task<Message> {
    sync(app);
    resources(app)
}

fn edit_tailscale(app: &mut App, change: impl FnOnce(&mut TailscaleSettings)) -> Task<Message> {
    if app.peers().panel.tailscale.applying {
        return Task::none();
    }
    let result = app.edit_config("Tailscale settings", |config| {
        let previous = config.network.tailscale.take();
        let mut settings = previous.clone().unwrap_or_else(|| config.network.effective_tailscale());
        change(&mut settings);
        config.network.tailscale = Some(settings.clone());
        if let Err(error) = config.validate() {
            config.network.tailscale = previous;
            return Err(error);
        }
        Ok(settings)
    });
    match result {
        Some(Ok(settings)) => {
            app.peers_mut().panel.tailscale.saved(settings.clone());
            apply_tailscale(app, move |node| async move { node.set_tailscale(settings, None).await })
        }
        Some(Err(error)) => {
            app.peers_mut().panel.tailscale.notice = Some(error.to_string());
            Task::none()
        }
        None => Task::none(),
    }
}

fn apply_tailscale<F: Future<Output = Result<()>> + Send + 'static>(
    app: &mut App,
    apply: impl FnOnce(Node) -> F,
) -> Task<Message> {
    let Some(node) = app.services.peer.get() else { return Task::none() };
    let work = apply(node);
    app.peers_mut().panel.tailscale.applying = true;
    app.peers_mut().panel.tailscale.notice = None;
    let generation = app.peers().generation;
    Task::perform(async move { work.await.map_err(|error| error.to_string()) }, move |result| own(Msg::TailscaleApplied(generation, result)))
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    use Msg as M;
    match msg {
        M::Started(result) => {
            let _ = app.report("The peer endpoint didn't start", result);
            sync(app);
        }
        M::Node(event) => return node_event(app, event),
        M::Done(Ok(outcome)) => return done(app, outcome),
        M::Done(Err(error)) => {
            app.notify(error);
            sync(app);
        }
        M::Resources(resources) => {
            app.peers_mut().panel.extra = resources;
            sync(app);
        }
        M::Stopped => return open_node(app),
        M::Edit(edit) => app.peers_mut().panel.edit(edit),
        M::AddPeer if app.peers().panel.valid_key() => {
            let panel = &mut app.peers_mut().panel;
            let (key, address) = (std::mem::take(&mut panel.add_key), std::mem::take(&mut panel.add_address));
            return call(app, |node| async move { node.add_peer(key.trim(), Some(address.trim()).filter(|a| !a.is_empty())).await.map(|()| Outcome::Done) });
        }
        M::AddPeer => {}
        M::AddNearby(key) => return call(app, |node| async move { node.add_nearby(&key).await.map(|()| Outcome::Done) }),
        M::Copy(text) => {
            app.notify("Key copied");
            return iced::clipboard::write(text);
        }
        M::Confirm => match app.peers_mut().panel.take_confirm() {
            Some(Confirm::RemovePeer(key)) => return call(app, |node| async move { node.remove_peer(&key.to_string()).map(|()| Outcome::Done) }),
            Some(Confirm::RevokeGrant(id)) => return call(app, |node| async move { node.revoke_grant(&id).await.map(|()| Outcome::Notice("Grant revoked".into())) }),
            Some(Confirm::Ssh) | None => {}
        },
        M::SaveRename => match app.peers_mut().panel.rename.take() {
            Some((key, name)) if !name.trim().is_empty() => return call(app, |node| async move { node.rename_peer(&key.to_string(), name.trim()).map(|()| Outcome::Done) }),
            _ => {}
        },
        M::SubmitGrant => {
            let Some(grant) = app.services.peer.get().and_then(|node| app.peers().panel.grant(node)) else { return Task::none() };
            return Task::perform(async move { grant.await.map(|()| Outcome::Notice("Grant created".into())).map_err(|e| e.to_string()) }, |r| own(M::Done(r)));
        }
        M::RenewGrant(id) => return call(app, |node| async move {
            let id = GrantId(id);
            let record = node.grant_store().issued()?.into_iter().find(|g| g.id == id).ok_or_else(|| Error::new(Errc::NotFound, "unknown grant"))?;
            let until = record.until_ms.map(|until| omgui_util::time::now_ms().saturating_add((until - record.created_ms).max(60_000)));
            node.renew_grant(&id, until).await.map(|()| Outcome::Notice("Grant renewed".into()))
        }),
        M::Check => return call(app, |node| async move {
            node.refresh_presence().await;
            Ok(Outcome::Done)
        }),
        M::ScanTailnet => return call(app, |node| async move {
            let found = node.scan_tailscale().await?;
            Ok(Outcome::Notice(format!("Tailnet scan found {found} node{}", if found == 1 { "" } else { "s" })))
        }),
        M::TailscaleMode(mode) => return edit_tailscale(app, move |settings| settings.mode = mode),
        M::TailscaleSaveSettings => {
            let draft = app.peers().panel.tailscale.draft.clone();
            return edit_tailscale(app, move |settings| {
                settings.hostname = draft.hostname.trim().to_owned();
                settings.ssh_routing = draft.ssh_routing;
            });
        }
        M::TailscaleOpenAuthUrl(url) => {
            if let Err(error) = app.services.opener.open_url(&url) {
                app.notify(format!("The browser did not open ({error}); copy the URL instead"));
            }
        }
        M::TailscaleCopyAuthUrl(url) => return iced::clipboard::write(url),
        M::TailscaleSubmitAuthKey => {
            let form = &mut app.peers_mut().panel.tailscale;
            if form.settings.mode == TailscaleMode::Builtin && !form.applying && let Some(key) = form.take_auth_key() {
                let settings = form.settings.clone();
                return apply_tailscale(app, move |node| async move { node.set_tailscale(settings, Some(key)).await });
            }
        }
        M::TailscaleLogout => {
            let form = &mut app.peers_mut().panel.tailscale;
            if std::mem::take(&mut form.confirm_logout) && form.settings.mode == TailscaleMode::Builtin && !form.applying {
                form.clear_auth_key();
                return apply_tailscale(app, |node| async move { node.tsnet_logout().await });
            }
        }
        M::TailscaleApplied(generation, result) if generation == app.peers().generation => {
            let form = &mut app.peers_mut().panel.tailscale;
            form.applying = false;
            form.notice = result.err();
            sync(app);
        }
        M::TailscaleApplied(..) => {}
        M::OpenRemote { peer, session } => return open_remote(app, peer, session),
        M::ForkRemote { peer, session } => return call(app, |node| async move { node.fork_remote(&peer, &session).await.map(Outcome::Forked) }),
        M::Browse { peer, folder } => return call(app, |node| async move {
            let entries = node.list_folder(&peer, &folder, "").await?;
            let can_write = node.shared_folders().iter().any(|f| f.peer.to_string() == peer && f.path == folder && f.can_write);
            Ok(Outcome::Folder { peer, folder, entries, can_write })
        }),
        msg => return folder_update(app, msg),
    }
    Task::none()
}

fn join(dir: &str, name: &str) -> String { if dir.is_empty() { name.to_owned() } else { format!("{dir}/{name}") } }

fn ask<T, F>(app: &mut App, path: String, work: impl FnOnce(Node, String, String, String) -> F, done: fn(String, Answered<T>) -> Msg) -> Task<Message>
where
    T: Send + 'static,
    F: Future<Output = Result<T>> + Send + 'static,
{
    let (Some(node), Some(b)) = (app.services.peer.get(), &app.peers().folder) else { return Task::none() };
    let work = work(node, b.peer.clone(), b.folder.clone(), path.clone());
    Task::perform(async move { work.await.map_err(|e| e.to_string()) }, move |result| own(done(path, result)))
}

fn list(app: &mut App, path: String) -> Task<Message> {
    if let Some(b) = &mut app.peers_mut().folder {
        b.loading = true;
    }
    ask(app, path, |node, peer, folder, path| async move { node.list_folder(&peer, &folder, &path).await }, Msg::Listed)
}

fn folder_update(app: &mut App, msg: Msg) -> Task<Message> {
    let Some(b) = &mut app.peers_mut().folder else { return Task::none() };
    let name = b.peer_name.clone();
    match msg {
        Msg::Enter(entry) => {
            let path = join(&b.path, &entry);
            return list(app, path);
        }
        Msg::Crumb(depth) => {
            let path = b.path.split('/').filter(|p| !p.is_empty()).take(depth).collect::<Vec<_>>().join("/");
            return list(app, path);
        }
        Msg::Refresh => {
            let path = b.path.clone();
            return list(app, path);
        }
        Msg::Listed(path, result) => {
            b.loading = false;
            match result {
                Ok(entries) => (b.path, b.entries) = (path, entries),
                Err(e) => app.notify(format!("{name} didn't list the folder: {e}")),
            }
        }
        Msg::OpenFile(entry) => {
            let path = join(&b.path, &entry);
            return ask(app, path, |node, peer, folder, path| async move { node.read_folder_file(&peer, &folder, &path).await }, Msg::Opened);
        }
        Msg::Opened(path, Ok(bytes)) => {
            let size = bytes.len();
            let preview = match String::from_utf8(bytes) {
                Ok(text) if !text.contains('\0') => Preview::Text(text_editor::Content::with_text(&text)),
                _ => Preview::Binary(size),
            };
            b.file = Some(OpenFile { path, preview, dirty: false, saving: false });
        }
        Msg::Opened(path, Err(e)) => app.notify(format!("{name} didn't open {path}: {e}")),
        Msg::EditFile(action) => {
            let edit = action.is_edit();
            if (!edit || b.can_write) && let Some(OpenFile { preview: Preview::Text(content), dirty, .. }) = &mut b.file {
                content.perform(action);
                *dirty |= edit;
            }
        }
        Msg::Save => {
            let can_write = b.can_write;
            let Some(file) = b.file.as_mut().filter(|f| can_write && !f.saving) else { return Task::none() };
            let Preview::Text(content) = &file.preview else { return Task::none() };
            let (bytes, path) = (content.text().into_bytes(), file.path.clone());
            file.saving = true;
            return ask(app, path, move |node, peer, folder, path| async move { node.write_folder_file(&peer, &folder, &path, &bytes).await }, Msg::Saved);
        }
        Msg::Saved(path, result) => {
            if let Some(file) = b.file.as_mut().filter(|f| f.path == path) {
                (file.saving, file.dirty) = (false, file.dirty && result.is_err());
            }
            match result {
                Ok(()) => {
                    app.notify(format!("Saved {path} on {name}"));
                    let shown = app.peers().folder.as_ref().map(|b| b.path.clone()).unwrap_or_default();
                    return list(app, shown);
                }
                Err(e) => app.notify(format!("{name} didn't save {path}: {e}")),
            }
        }
        Msg::CloseFile => b.file = None,
        Msg::CloseFolder => {
            app.peers_mut().folder = None;
            return shell::close_screen(app, SCREEN);
        }
        _ => {}
    }
    Task::none()
}

pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    if matches!(change, Change::Loaded(_) | Change::TurnStarted { .. } | Change::Closed(_)) {
        sync(app);
    }
    Task::none()
}

pub fn subscription(app: &App) -> Subscription<Message> {
    app.services.peer.get().map_or_else(Subscription::none, |node| {
        let opened = node.clone();
        watch((node.key(), app.peers().generation), move || opened.events(), |event| Some(own(Msg::Node(event.unwrap_or(NodeEvent::Changed)))))
    })
}

pub fn view_tab<'a>(app: &'a App, id: &str) -> Option<Element<'a, Message>> { (id == TAB).then(|| app.peers().panel.view().map(own)) }

pub fn view_screen(app: &App) -> Element<'_, Message> {
    match &app.peers().folder {
        Some(browser) => browser_view(browser).map(own),
        None => sessions::remote::view(app).unwrap_or_else(|| iced::widget::Space::new().into()),
    }
}

fn browser_view(b: &Browser) -> Element<'_, Msg> {
    let access = if b.can_write { "read, write" } else { "read only" };
    let title = column![label(b.folder.as_str(), TextRole::Title, Tone::Normal), label(format!("Shared by {} · {access}", b.peer_name), TextRole::Caption, Tone::Muted)];
    let actions = [text_button("Refresh", ButtonKind::Secondary, Some(Msg::Refresh)), icon_button(Icon::X, "Close", Some(Msg::CloseFolder))];
    let header = row![title.spacing(sp(SpaceRole::Xs)).width(Fill)].extend(actions).spacing(sp(SpaceRole::M)).align_y(Alignment::Center);
    let parts: Vec<&str> = b.path.split('/').filter(|part| !part.is_empty()).collect();
    let root = b.folder.rsplit('/').find(|part| !part.is_empty()).unwrap_or(b.folder.as_str());
    let crumbs = std::iter::once(root).chain(parts.iter().copied()).enumerate().map(|(depth, part)| {
        let chevron = (depth > 0).then(|| tinted(Icon::ChevronRight, TextRole::Caption, Tone::Muted));
        let crumb = button(label(part, TextRole::Label, Tone::Normal)).padding(sp(SpaceRole::Xs) / 2.0).style(style::button(ButtonKind::Row { selected: depth == parts.len() }));
        row![].push(chevron).push(crumb.on_press(Msg::Crumb(depth))).align_y(Alignment::Center).into()
    });
    let crumbs = row(crumbs).spacing(sp(SpaceRole::Xs) / 2.0);
    let empty = b.entries.is_empty().then(|| label(if b.loading { "Listing…" } else { "This folder is empty" }, TextRole::Label, Tone::Muted));
    let selected = b.file.as_ref().and_then(|f| {
        let (dir, name) = f.path.rsplit_once('/').unwrap_or(("", f.path.as_str()));
        (dir == b.path).then_some(name)
    });
    let entries = b.entries.iter().map(|entry| {
        let selected = selected == Some(entry.name.as_str());
        let (glyph, detail, message) = match entry.dir {
            true => (Icon::Folder, String::new(), Msg::Enter(entry.name.clone())),
            false => (Icon::FileText, format_bytes(entry.size), Msg::OpenFile(entry.name.clone())),
        };
        let content = row![tinted(glyph, TextRole::Body, Tone::Muted), label(entry.name.as_str(), TextRole::Label, Tone::Normal).width(Fill), label(detail, TextRole::Caption, Tone::Muted)];
        button(content.spacing(sp(SpaceRole::S)).align_y(Alignment::Center)).width(Fill).padding([sp(SpaceRole::Xs), sp(SpaceRole::S)]).style(style::button(ButtonKind::Row { selected })).on_press(message).into()
    });
    let list = column![].push(empty).extend(entries).spacing(sp(SpaceRole::Xs) / 2.0);
    let files = card(scrollable(list).height(Fill)).padding(sp(SpaceRole::Xs)).width(width(LayoutRole::ListWidth)).height(Fill);
    let preview = match &b.file {
        None => card(label("Pick a file to open it here", TextRole::Label, Tone::Muted)).center(Fill),
        Some(file) => {
            let editable = b.can_write && matches!(file.preview, Preview::Text(_));
            let state: Element<'_, Msg> = match editable {
                true => text_button(if file.saving { "Saving…" } else if file.dirty { "Save" } else { "Saved" }, ButtonKind::Primary, (file.dirty && !file.saving).then_some(Msg::Save)),
                false => label("View only", TextRole::Caption, Tone::Muted).into(),
            };
            let bar = row![tinted(Icon::FileText, TextRole::Body, Tone::Muted), label(file.path.as_str(), TextRole::Label, Tone::Normal).width(Fill), state, icon_button(Icon::X, "Close file", Some(Msg::CloseFile))];
            let body: Element<'_, Msg> = match &file.preview {
                Preview::Text(content) => {
                    let editor = text_editor(content).size(ts(TextRole::Label)).font(tokens().font(TextRole::Mono)).height(Fill).padding(sp(SpaceRole::S));
                    if editable { editor.on_action(Msg::EditFile).into() } else { editor.into() }
                }
                Preview::Binary(size) => container(label(format!("Binary file, {}; no text preview", format_bytes(*size as u64)), TextRole::Label, Tone::Muted)).center(Fill).into(),
            };
            card(column![bar.spacing(sp(SpaceRole::S)).align_y(Alignment::Center), body].spacing(sp(SpaceRole::S))).padding(sp(SpaceRole::S)).height(Fill)
        }
    };
    let panes = row![files, container(preview).width(Fill).height(Fill)].spacing(sp(SpaceRole::M)).height(Fill);
    column![header, crumbs, panes].spacing(sp(SpaceRole::M)).padding([sp(SpaceRole::L), sp(SpaceRole::Xl)]).into()
}

#[cfg(test)]
mod tests {
    use crate::app::Lifecycle as _;
    use super::*;

    #[test]
    fn peer_ids_and_recents_route_to_peers() {
        for (id, remote) in [("peer:abc:s1", true), ("omgui-1-2-3", false), ("peer", false)] {
            assert_eq!(sessions::remote::is_remote(id), remote);
        }
        let mut test = crate::app::tests::TestApp::test("omp");
        assert!(nodes(&test.app).iter().any(|n| n.local && n.key == test.app.services.node.key), "this machine is listed");
        test.send(Message::Shell(shell::Msg::Sidebar(crate::shell::sidebar::Msg::Delete("peer:node:session".into()))));
        assert!(test.app.shell.notice.as_deref().unwrap_or_default().starts_with("A peer's session is deleted on its own node"));
    }

    #[test]
    fn tailscale_modes_persist_and_preserve_unknown_keys() {
        let mut test = crate::app::tests::TestApp::test("omp");
        let path = test.app.services.config.path().to_owned();
        std::fs::write(&path, "version = 1\nfuture = true\n[network.tailscale]\nfuture_flag = 42\n").unwrap();

        for (mode, serialized) in [(TailscaleMode::System, "system"), (TailscaleMode::Builtin, "builtin"), (TailscaleMode::Off, "off")] {
            test.send(own(Msg::TailscaleMode(mode)));
            let config: toml::Table = std::fs::read_to_string(&path).unwrap().parse().unwrap();
            assert_eq!(config["network"]["tailscale"]["mode"].as_str(), Some(serialized));
            assert_eq!(config["network"]["tailscale"]["future_flag"].as_integer(), Some(42));
            assert_eq!(config["future"].as_bool(), Some(true));
            assert_eq!(test.app.peers().panel.tailscale.settings.mode, mode);
        }
    }

    #[test]
    fn tailscale_invalid_hostname_leaves_valid_config_and_shows_inline_notice() {
        let mut test = crate::app::tests::TestApp::test("omp");
        test.send(own(Msg::TailscaleMode(TailscaleMode::Builtin)));
        test.send(own(Msg::Edit(Edit::TailscaleHostname("omgui-test".into()))));
        test.send(own(Msg::Edit(Edit::TailscaleSshRouting(false))));
        test.send(own(Msg::TailscaleSaveSettings));

        let store = test.app.services.config.clone();
        let settings = store.load().unwrap().network.effective_tailscale();
        assert_eq!(settings.hostname, "omgui-test");
        assert!(!settings.ssh_routing);
        let before = std::fs::read(store.path()).unwrap();

        test.send(own(Msg::Edit(Edit::TailscaleHostname("-bad".into()))));
        test.send(own(Msg::TailscaleSaveSettings));
        assert_eq!(std::fs::read(store.path()).unwrap(), before);
        let notice = test.app.peers().panel.tailscale.notice.as_deref().unwrap();
        assert!(notice.contains("hostname") && notice.contains("DNS label"));
        let mut ui = peers_view(&test.app);
        assert!(ui.find(notice).is_ok());
    }

    #[test]
    fn tailscale_auth_key_clears_before_the_async_request_and_stays_out_of_config() {
        let mut test = crate::app::tests::TestApp::test("omp");
        test.send(own(Msg::TailscaleMode(TailscaleMode::Builtin)));
        let key = "tskey-auth-test-only";
        let edit = Edit::TailscaleAuthKey(key.to_owned().into());
        assert!(!format!("{edit:?}").contains(key));
        test.send(own(Msg::Edit(edit)));
        let before = std::fs::read(test.app.services.config.path()).unwrap();

        let submit = test.app.update(own(Msg::TailscaleSubmitAuthKey));
        assert!(test.app.peers_mut().panel.tailscale.take_auth_key().is_none());
        test.run(submit);
        assert_eq!(std::fs::read(test.app.services.config.path()).unwrap(), before);
    }

    fn peers_view(app: &App) -> iced_test::Simulator<'_, Message> {
        iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1000.0, 800.0), view_tab(app, TAB).unwrap())
    }

    #[test]
    fn tailscale_browser_button_opens_the_exact_login_url() {
        use omgui_contracts::harness::UrlOpener;
        use omgui_p2p::BuiltinTailscaleState;
        use std::sync::Mutex;

        #[derive(Default)]
        struct BrowserOpener(Mutex<Vec<String>>);
        impl UrlOpener for BrowserOpener {
            fn open_url(&self, url: &str) -> Result<()> {
                self.0.lock().unwrap().push(url.to_owned());
                Ok(())
            }
        }

        let opened = Arc::new(BrowserOpener::default());
        let mut test = crate::app::tests::TestApp::test_with_opener("omp", opened.clone());
        test.send(own(Msg::TailscaleMode(TailscaleMode::Builtin)));
        let url = "https://login.example.com/register/a-b?state=123";
        let status = test.app.peers_mut().panel.data.status.as_mut().unwrap();
        status.endpoint = Endpoint::Listening { udp: Vec::new(), tcp: (Ipv4Addr::LOCALHOST, 12345).into() };
        status.builtin_tailscale = BuiltinTailscaleState::NeedsLogin { auth_url: Some(url.to_owned()) };
        let mut ui = peers_view(&test.app);
        ui.click("Sign in in browser").unwrap();
        for message in ui.into_messages() { test.send(message); }
        assert_eq!(*opened.0.lock().unwrap(), [url]);
    }

    #[test]
    fn peer_transport_badges_render() {
        use omgui_p2p::TransportKind;
        let badges = [
            (Some(TransportKind::Quic), "direct (QUIC)"),
            (Some(TransportKind::Tcp), "TCP fallback"),
            (Some(TransportKind::TailscaleDirect), "Tailscale direct"),
            (Some(TransportKind::TailscaleRelay), "Tailscale relay (DERP)"),
            (None, "disconnected"),
        ];
        for (transport, text) in badges {
            let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(300.0, 80.0), panel::transport_badge(transport));
            assert!(ui.find(text).is_ok(), "missing {text}");
        }
    }
}
