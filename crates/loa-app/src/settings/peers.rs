//! This node on the peer network: the Peers tab, peers' sessions in Recents and opened, and peers' shared folders.

mod panel;

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;

use iced::widget::{button, column, container, row, scrollable, text_editor};
use iced::{Alignment, Element, Fill, Subscription, Task};
use loa_bus::SessionId;
use loa_contracts::harness::{Answer, Prompt};
use loa_p2p::{Endpoint, FolderEntry, Node, NodeConfig, NodeEvent, RelayConfig, RemoteView};
use loa_settings::app::Relay;
use loa_trust::{GrantId, Resource};
use loa_util::error::{Errc, Error, Result};

use crate::app::{App, Message};
use crate::commands::Command;
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Tone};
use crate::kit::text::format_bytes;
use crate::kit::theme::{LayoutRole, SpaceRole, TextRole, sp, text_size as ts, width};
use crate::kit::widgets::{card, icon_button, label, text_button};
use crate::sessions::{self, Change};
use crate::shell::{self, sidebar::NodeStatus};
use crate::watch::watch;
use crate::decisions;
use panel::{Confirm, Edit, Panel};

const TAB: &str = "peers";
const SCREEN: &str = "peers";

type Answered<T> = std::result::Result<T, String>;

#[derive(Clone, Debug)]
pub enum Msg {
    Started(Answered<()>),
    Node(NodeEvent),
    Done(Answered<Outcome>),
    Resources(Vec<(Resource, String)>),
    /// The old endpoint stopped; open the node again with the saved settings.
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
    OpenRemote { peer: String, session: String },
    ForkRemote { peer: String, session: String },
    Browse { peer: String, folder: String },
    // The shared folder browser.
    Enter(String),
    /// Go to the folder `depth` levels below the shared folder (0 is the shared folder).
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

#[derive(Clone, Debug)]
pub enum Outcome {
    Done,
    Notice(String),
    Opened(Arc<RemoteView>),
    /// A fork of a peer's session, now a local session with this id.
    Forked(String),
    Folder { peer: String, folder: String, entries: Vec<FolderEntry>, can_write: bool },
}

#[derive(Default)]
pub struct State {
    panel: Panel,
    /// `None` when its stores couldn't be opened; the reason was shown.
    node: Option<Node>,
    /// Bumped each time the node is opened again, so its event feed restarts.
    generation: u64,
    folder: Option<Browser>,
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

/// A peer's shared folder browsed over `omp/folder/1`.
struct Browser {
    peer: String,
    peer_name: String,
    /// The granted folder, absolute on the peer.
    folder: String,
    /// The folder shown, relative to `folder`; empty for the folder itself.
    path: String,
    entries: Vec<FolderEntry>,
    can_write: bool,
    file: Option<OpenFile>,
    loading: bool,
}

fn own(msg: Msg) -> Message { Message::Peers(msg) }

pub const COMMANDS: &[Command] = &[
    Command::new("peers.copy_key", "Copy this node's key", "Peers", |app, _| {
        app.notify("Key copied");
        iced::clipboard::write(app.services.node.key.clone())
    }),
    Command::new("peers.refresh", "Check peers now", "Peers", |app, _| update(app, Msg::Check)),
    Command::new("peers.scan_tailnet", "Scan the tailnet for nodes", "Peers", |app, _| update(app, Msg::ScanTailnet)),
    Command::new("peers.restart", "Restart the peer endpoint with the network settings", "Peers", |app, _| restart(app)),
];

pub fn is_remote(id: &str) -> bool { sessions::remote::is_remote(id) }

pub fn boot(app: &mut App) -> Task<Message> { open_node(app) }

/// The node's settings from the saved `[network]`: the port, the relay, and which discovery runs.
fn node_config(app: &mut App) -> NodeConfig {
    let network = app.read_config("network settings, using the defaults").unwrap_or_default().network;
    let mut config = NodeConfig::new(loa_p2p::data_dir(&app.services.dirs.data), app.services.node.label.clone(), env!("CARGO_PKG_VERSION"));
    config.bind = SocketAddr::from((Ipv4Addr::UNSPECIFIED, network.port));
    // loa-p2p reaches peers through relays the user runs; it has no public ones.
    config.relay = match &network.relay {
        Relay::Url(url) => RelayConfig::SelfHosted(url.clone()),
        Relay::Default | Relay::Off => RelayConfig::Off,
    };
    config.mdns = network.discovery.mdns;
    if !network.discovery.tailscale {
        config.tailscale = None;
    }
    config
}

/// Opens the node over the app's library and grant store; the task starts its endpoint.
fn open_node(app: &mut App) -> Task<Message> {
    app.peers.generation += 1;
    let config = node_config(app);
    let s = &app.services;
    match Node::open(config, &s.node.identity, s.node.key_source.clone(), Arc::clone(&s.library), Arc::clone(&s.node.grants)) {
        Ok(node) => {
            s.node.peer_access.set(node.authorizer());
            s.peer.set(Some(node.clone()));
            app.peers.node = Some(node.clone());
            sync(app);
            Task::batch([Task::perform(async move { node.start().await.map_err(|e| e.to_string()) }, |r| own(Msg::Started(r))), resources(app)])
        }
        Err(error) => {
            app.peers.node = None;
            s.peer.set(None);
            app.notify(format!("The peer node can't open its stores: {error}"));
            sync(app);
            Task::none()
        }
    }
}

pub fn nodes(app: &App) -> Vec<NodeStatus> {
    let local = &app.services.node;
    let data = &app.peers.panel.data;
    let online = app.peers.node.is_some() && data.status.as_ref().is_some_and(|s| matches!(s.endpoint, Endpoint::Listening { .. }));
    let mut nodes = vec![NodeStatus { key: local.key.clone(), name: local.label.clone(), online, local: true }];
    if app.peers.node.is_some() {
        nodes.extend(data.peers.iter().map(|peer| NodeStatus { key: peer.key.to_string(), name: data.peer_name(peer.key), online: peer.online, local: false }));
    }
    nodes
}

/// Brings the panel, the sidebar's machines and peers' sessions in line with the node.
fn sync(app: &mut App) {
    if let Some(node) = &app.peers.node {
        app.peers.panel.refresh(node, loa_core::now_ms());
    }
    let shared = std::mem::take(&mut app.peers.panel.data.remote);
    sessions::remote::list(app, &shared);
    app.peers.panel.data.remote = shared;
}

/// Looks up the SSH hosts and running MCP servers' surfaces that grants can name.
fn resources(app: &mut App) -> Task<Message> {
    if app.peers.node.is_none() {
        return Task::none();
    }
    let hosts: Vec<String> = app.read_config("SSH hosts").unwrap_or_default().remote_hosts.into_keys().collect();
    let mcp = app.services.node.mcp.clone();
    Task::perform(async move {
        let mut resources: Vec<(Resource, String)> = hosts.into_iter().map(|host| (Resource::Ssh { host: host.clone() }, format!("SSH {host}"))).collect();
        for spec in mcp.specs() {
            // Servers that aren't running or declare no surfaces offer none.
            for (uri, _) in mcp.surfaces(&spec.name).await.unwrap_or_default() {
                resources.push((Resource::Surface { uri: uri.to_string() }, format!("Surface {uri}")));
            }
        }
        resources
    }, |r| own(Msg::Resources(r)))
}

fn call<F: Future<Output = Result<Outcome>> + Send + 'static>(app: &mut App, work: impl FnOnce(Node) -> F) -> Task<Message> {
    let Some(node) = app.peers.node.clone() else {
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
            let name = app.peers.panel.data.peer_name(view.peer());
            app.peers.folder = None;
            task = sessions::remote::opened(app, view, name);
        }
        Outcome::Forked(id) => {
            task = crate::shell::sidebar::open_session(app, id);
            app.notify("Forked into a session on this node; it runs on this node's harness and keys");
        }
        Outcome::Folder { peer, folder, entries, can_write } => {
            let peer_name = Node::parse_key(&peer).map_or_else(|_| peer.clone(), |key| app.peers.panel.data.peer_name(key));
            app.peers.folder = Some(Browser { peer, peer_name, folder, path: String::new(), entries, can_write, file: None, loading: false });
            task = sessions::remote::close(app);
            shell::show_screen(app, SCREEN);
        }
    }
    sync(app);
    task
}

/// A peer asks this node to run a prompt or answer a decision.
fn node_event(app: &mut App, event: NodeEvent) -> Task<Message> {
    match event {
        NodeEvent::Changed => {
            sync(app);
            Task::none()
        }
        NodeEvent::PromptRequested { peer, session, text } => {
            let opened = crate::shell::sidebar::open_session(app, session.clone());
            let notice = format!("{} sent a prompt to this session", app.peers.panel.data.peer_name(peer));
            let sent = sessions::send(app, SessionId::from(session), Prompt { text, attachments: Vec::new(), by: peer.to_string() });
            app.notify(notice);
            Task::batch([opened, sent])
        }
        NodeEvent::AnswerRequested { peer, session, decision, values, reason } => {
            decisions::answer(app, SessionId::from(session), decision, Answer { values, reason, by: peer.to_string() })
        }
    }
}

fn restart(app: &mut App) -> Task<Message> {
    app.peers.folder = None;
    let closed = sessions::remote::close(app);
    close_screen(app);
    let stopped = match app.peers.node.take() {
        Some(node) => Task::perform(async move { node.stop().await }, |()| own(Msg::Stopped)),
        None => Task::done(own(Msg::Stopped)),
    };
    Task::batch([closed, stopped])
}

fn close_screen(app: &mut App) {
    if app.shell.screen == Some(SCREEN) {
        app.shell.screen = None;
    }
}

fn open_remote(app: &mut App, peer: String, session: String) -> Task<Message> {
    call(app, |node| async move { Ok(Outcome::Opened(Arc::new(node.open_remote(&peer, &session).await?))) })
}

pub fn open_recent(app: &mut App, id: String) -> Task<Message> {
    let Some((peer, session)) = id.strip_prefix(sessions::remote::PREFIX).and_then(|rest| rest.split_once(':')) else { return Task::none() };
    if sessions::remote::show(app, &id) {
        app.peers.folder = None;
        return Task::none();
    }
    open_remote(app, peer.to_owned(), session.to_owned())
}

pub fn open(app: &mut App) -> Task<Message> {
    let tab = shell::open_tab(app, TAB);
    Task::batch([tab, refresh(app)])
}

/// Re-reads the node without switching the panel tab, for Settings › Peers.
pub fn refresh(app: &mut App) -> Task<Message> {
    sync(app);
    resources(app)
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
            if let Some(node) = &app.peers.node {
                node.set_resources(resources);
            }
            sync(app);
        }
        M::Stopped => return open_node(app),
        M::Edit(edit) => app.peers.panel.edit(edit),
        M::AddPeer if app.peers.panel.valid_key() => {
            let panel = &mut app.peers.panel;
            let (key, address) = (std::mem::take(&mut panel.add_key), std::mem::take(&mut panel.add_address));
            return call(app, |node| async move { node.add_peer(key.trim(), Some(address.trim()).filter(|a| !a.is_empty())).await.map(|()| Outcome::Done) });
        }
        M::AddPeer => {}
        M::AddNearby(key) => return call(app, |node| async move { node.add_nearby(&key).await.map(|()| Outcome::Done) }),
        M::Copy(text) => {
            app.notify("Key copied");
            return iced::clipboard::write(text);
        }
        M::Confirm => match app.peers.panel.take_confirm() {
            Some(Confirm::RemovePeer(key)) => return call(app, |node| async move { node.remove_peer(&key.to_string()).map(|()| Outcome::Done) }),
            Some(Confirm::RevokeGrant(id)) => return call(app, |node| async move { node.revoke_grant(&id).await.map(|()| Outcome::Notice("Grant revoked".into())) }),
            Some(Confirm::Ssh) | None => {}
        },
        M::SaveRename => match app.peers.panel.rename.take() {
            Some((key, name)) if !name.trim().is_empty() => return call(app, |node| async move { node.rename_peer(&key.to_string(), name.trim()).map(|()| Outcome::Done) }),
            _ => {}
        },
        M::SubmitGrant => {
            let Some(grant) = app.peers.node.clone().and_then(|node| app.peers.panel.grant(node)) else { return Task::none() };
            return Task::perform(async move { grant.await.map(|()| Outcome::Notice("Grant created".into())).map_err(|e| e.to_string()) }, |r| own(M::Done(r)));
        }
        M::RenewGrant(id) => return call(app, |node| async move {
            let id = GrantId(id);
            let record = node.grant_store().issued()?.into_iter().find(|g| g.id == id).ok_or_else(|| Error::new(Errc::NotFound, "unknown grant"))?;
            let until = record.until_ms.map(|until| loa_util::time::now_ms().saturating_add((until - record.created_ms).max(60_000)));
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

/// Asks the peer about `path` with `work(node, peer, folder, path)` and answers with `done(path, result)`.
fn ask<T, F>(app: &mut App, path: String, work: impl FnOnce(Node, String, String, String) -> F, done: fn(String, Answered<T>) -> Msg) -> Task<Message>
where
    T: Send + 'static,
    F: Future<Output = Result<T>> + Send + 'static,
{
    let (Some(node), Some(b)) = (app.peers.node.clone(), &app.peers.folder) else { return Task::none() };
    let work = work(node, b.peer.clone(), b.folder.clone(), path.clone());
    Task::perform(async move { work.await.map_err(|e| e.to_string()) }, move |result| own(done(path, result)))
}

fn list(app: &mut App, path: String) -> Task<Message> {
    if let Some(b) = &mut app.peers.folder {
        b.loading = true;
    }
    ask(app, path, |node, peer, folder, path| async move { node.list_folder(&peer, &folder, &path).await }, Msg::Listed)
}

fn folder_update(app: &mut App, msg: Msg) -> Task<Message> {
    let Some(b) = &mut app.peers.folder else { return Task::none() };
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
                    let shown = app.peers.folder.as_ref().map(|b| b.path.clone()).unwrap_or_default();
                    return list(app, shown);
                }
                Err(e) => app.notify(format!("{name} didn't save {path}: {e}")),
            }
        }
        Msg::CloseFile => b.file = None,
        Msg::CloseFolder => {
            app.peers.folder = None;
            close_screen(app);
        }
        _ => {}
    }
    Task::none()
}

/// New sessions and prompts become resources grants can name.
pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    if matches!(change, Change::Loaded(_) | Change::TurnStarted { .. } | Change::Closed(_)) {
        sync(app);
    }
    Task::none()
}

/// The node's events; a feed that fell behind reports a change.
pub fn subscription(app: &App) -> Subscription<Message> {
    app.peers.node.as_ref().map_or_else(Subscription::none, |node| {
        let opened = node.clone();
        watch((node.key(), app.peers.generation), move || opened.events(), |event| Some(own(Msg::Node(event.unwrap_or(NodeEvent::Changed)))))
    })
}

pub fn view_tab<'a>(app: &'a App, id: &str) -> Option<Element<'a, Message>> { (id == TAB).then(|| app.peers.panel.view().map(own)) }

pub fn view_screen(app: &App) -> Element<'_, Message> {
    match &app.peers.folder {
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
                    let editor = text_editor(content).size(ts(TextRole::Label)).font(iced::Font::MONOSPACE).height(Fill).padding(sp(SpaceRole::S));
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
    use super::*;

    #[test]
    fn peer_ids_and_recents_route_to_peers() {
        for (id, remote) in [("peer:abc:s1", true), ("loa-1-2-3", false), ("peer", false)] {
            assert_eq!(is_remote(id), remote);
        }
        let mut test = App::test("omp");
        assert!(nodes(&test.app).iter().any(|n| n.local && n.key == test.app.services.node.key), "this machine is listed");
        test.send(Message::Shell(shell::Msg::Sidebar(crate::shell::sidebar::Msg::Delete("peer:node:session".into()))));
        assert!(test.app.shell.notice.as_deref().unwrap_or_default().starts_with("A peer's session is deleted on its own node"));
    }
}
