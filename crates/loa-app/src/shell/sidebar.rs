//! The left sidebar: machine switcher, New session, Search, Projects (the highlighted one lists its
//! sessions), Pinned, Recents and a footer.

use std::collections::BTreeSet;

use iced::widget::{Column, button, column, container, hover, row, rule, scrollable, space, text, text_input, tooltip};
use iced::{Alignment, Element, Fill, Padding, Task};
use loa_contracts::session::SessionSummary;

use crate::app::{App, Message};
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{ColorRole as C, RadiusRole, SpaceRole as Sp, TextRole as T, pad_x, sp, text_size as ts, tokens};
use crate::kit::widgets::{label, meter};
use crate::settings;
use crate::shell::windows::{ConfigsTab, Msg as Window, SettingsTab};

pub const SEARCH_ID: &str = "loa-sidebar-search";
/// Recents rows drawn at first, and added by each "Show more".
pub const RECENTS_PAGE: usize = 50;
/// Sessions listed under the highlighted project.
pub const PROJECT_SESSIONS: usize = 8;

/// The footer's usage meter: the used share of the tightest limit and its window.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageMeter {
    pub fraction: f32,
    pub label: String,
}

/// Which machine's sessions the sidebar lists.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum NodeFilter {
    #[default]
    All,
    Node(String),
}

impl NodeFilter {
    pub fn matches(&self, node: &str) -> bool { if let Self::Node(key) = self { key == node } else { true } }
}

/// A machine the sidebar lists sessions of; `local` is this one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeStatus {
    pub key: String,
    pub name: String,
    pub online: bool,
    pub local: bool,
}

#[derive(Debug, Default)]
pub struct State {
    /// The sessions on disk and open, newest summary each.
    sessions: Vec<SessionSummary>,
    pub pins: BTreeSet<String>,
    pub pinned_projects: BTreeSet<String>,
    query: String,
    pub active: Option<String>,
    pub active_project: Option<String>,
    /// `None` lists this computer.
    machine: Option<NodeFilter>,
    filter: NodeFilter,
    /// Indices into `sessions` of the listed pinned and unpinned sessions, newest first.
    pinned_order: Vec<usize>,
    recent_order: Vec<usize>,
    recents_pages: usize,
    machines_open: bool,
    move_menu: Option<String>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Search(String),
    OpenPeers,
    ToggleMachines,
    PickMachine(NodeFilter),
    OpenSession(String),
    TogglePin(String),
    ToggleProjectPin(String),
    ShowMoreRecents,
    ToggleMoveMenu(String),
    MoveTo { id: String, project: Option<String> },
    Delete(String),
    OpenProject(String),
    NewProject,
    NewChatIn(String),
    AskDeleteProject(String),
    /// Sessions read from disk at startup; `empty` lists sessions with no turns.
    Recents { summaries: Vec<SessionSummary>, problems: Vec<String>, empty: Vec<String> },
}

impl State {
    pub fn session(&self, id: &str) -> Option<&SessionSummary> { self.sessions.iter().find(|s| s.id == id) }
    /// Listed pinned sessions, newest first.
    pub fn pinned(&self) -> Vec<&SessionSummary> { self.pinned_order.iter().map(|&i| &self.sessions[i]).collect() }
    /// Listed unpinned sessions, newest first.
    pub fn recents(&self) -> Vec<&SessionSummary> { self.recent_order.iter().map(|&i| &self.sessions[i]).collect() }
    fn recents_limit(&self) -> usize { RECENTS_PAGE * (self.recents_pages + 1) }

    /// The node `key`, or an offline stand-in named by its first eight characters.
    pub fn node(&self, app: &App, key: &str) -> NodeStatus {
        let nodes = settings::peers::nodes(app);
        nodes.into_iter().find(|n| n.key == key).unwrap_or_else(|| NodeStatus { key: key.to_owned(), name: short(key).to_owned(), online: false, local: false })
    }
}

fn short(key: &str) -> &str { key.char_indices().nth(8).map_or(key, |(cut, _)| &key[..cut]) }

fn name_of(nodes: &[NodeStatus], key: &str) -> String { nodes.iter().find(|n| n.key == key).map_or_else(|| short(key).to_owned(), |n| n.name.clone()) }

/// Pins or unpins `key` in the sidebar and in `pinned` (`pinned_projects` for a `project`): the one writer of both tables.
pub fn save_pin(app: &mut App, project: bool, key: &str, on: bool) {
    let set = |pins: &mut BTreeSet<String>| if on { pins.insert(key.to_owned()); } else { pins.remove(key); };
    let s = &mut app.shell.sidebar;
    set(if project { &mut s.pinned_projects } else { &mut s.pins });
    app.edit_config("pins", |config| set(if project { &mut config.pinned_projects } else { &mut config.pinned }));
}

/// Rebuilds the listed orders from the sessions, pins, search, machine and the peers' nodes.
pub fn reorder(app: &mut App) {
    let nodes = settings::peers::nodes(app);
    let s = &mut app.shell.sidebar;
    let filter = s.machine.clone().unwrap_or_else(|| nodes.iter().find(|n| n.local).map_or(NodeFilter::All, |n| NodeFilter::Node(n.key.clone())));
    if filter != s.filter {
        (s.filter, s.recents_pages) = (filter, 0);
    }
    let query = s.query.to_lowercase();
    let terms: Vec<&str> = query.split_whitespace().collect();
    let (mut pinned, mut recent) = (Vec::new(), Vec::new());
    for (i, summary) in s.sessions.iter_mut().enumerate() {
        summary.pinned = s.pins.contains(&summary.id);
        let hay = [Some(summary.title.as_str()), summary.project.as_deref(), Some(&name_of(&nodes, &summary.node))].into_iter().flatten().collect::<Vec<_>>().join("\n").to_lowercase();
        if s.filter.matches(&summary.node) && terms.iter().all(|t| hay.contains(t)) {
            if summary.pinned { pinned.push(i) } else { recent.push(i) }
        }
    }
    let sessions = &s.sessions;
    let newest = |a: &usize, b: &usize| sessions[*b].updated.cmp(&sessions[*a].updated).then_with(|| sessions[*a].id.cmp(&sessions[*b].id));
    pinned.sort_by(newest);
    recent.sort_by(newest);
    (s.pinned_order, s.recent_order) = (pinned, recent);
}

/// Adds or replaces a session's entry.
pub fn upsert(app: &mut App, summary: SessionSummary) {
    let s = &mut app.shell.sidebar;
    if summary.pinned {
        s.pins.insert(summary.id.clone());
    }
    match s.sessions.iter_mut().find(|each| each.id == summary.id) {
        Some(each) => *each = summary,
        None => s.sessions.push(summary),
    }
    reorder(app);
}

pub fn remove(app: &mut App, id: &str) {
    app.shell.sidebar.sessions.retain(|s| s.id != id);
    reorder(app);
}

/// Session ids in the sidebar's order: Pinned, then Recents, as searched.
pub fn order(app: &App) -> Vec<String> {
    let s = &app.shell.sidebar;
    s.pinned().into_iter().chain(s.recents()).map(|summary| summary.id.clone()).collect()
}

/// Shows the next (or previous) session after the highlighted one, wrapping.
pub fn step(app: &mut App, forward: bool) -> Task<Message> {
    let order = order(app);
    if order.is_empty() {
        app.notify("No sessions yet");
        return Task::none();
    }
    let current = app.shell.sidebar.active.as_deref().and_then(|active| order.iter().position(|id| id == active));
    let len = order.len();
    let index = match (current, forward) {
        (Some(i), true) => (i + 1) % len,
        (Some(i), false) => (i + len - 1) % len,
        (None, true) => 0,
        (None, false) => len - 1,
    };
    open_session(app, order[index].clone())
}

/// Opens `id` as a click on its row does.
pub fn open_session(app: &mut App, id: String) -> Task<Message> { update(app, Msg::OpenSession(id)) }

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let s = &mut app.shell.sidebar;
    match msg {
        Msg::Search(query) => s.query = query,
        Msg::ToggleMachines => s.machines_open = !s.machines_open,
        Msg::PickMachine(filter) => (s.machine, s.machines_open) = (Some(filter), false),
        Msg::OpenPeers => {
            s.machines_open = false;
            return crate::shell::windows::update(app, Window::OpenSettings(SettingsTab::Peers));
        }
        Msg::OpenSession(id) => {
            s.active = Some(id.clone());
            app.shell.windows.overlay = None;
            return if settings::peers::is_remote(&id) { settings::peers::open_recent(app, id) } else { crate::live::open(app, loa_bus::SessionId::from(id)) };
        }
        Msg::TogglePin(id) => {
            let on = !s.pins.contains(&id);
            save_pin(app, false, &id, on);
        }
        Msg::ToggleProjectPin(project) => {
            let on = !s.pinned_projects.contains(&project);
            save_pin(app, true, &project, on);
            return Task::none();
        }
        Msg::ShowMoreRecents => {
            s.recents_pages += 1;
            return Task::none();
        }
        Msg::ToggleMoveMenu(id) => {
            s.move_menu = (s.move_menu.as_deref() != Some(id.as_str())).then_some(id);
            return Task::none();
        }
        Msg::MoveTo { id, project } => {
            s.move_menu = None;
            return settings::projects::move_session(app, id, project);
        }
        Msg::Delete(id) if settings::peers::is_remote(&id) => {
            app.notify("A peer's session is deleted on its own node; revoke or let the grant end to hide it");
            return Task::none();
        }
        Msg::Delete(id) => return crate::sessions::delete(app, &id),
        Msg::OpenProject(project) => return settings::projects::open(app, project),
        Msg::NewProject => return settings::projects::new(app),
        Msg::NewChatIn(project) => return settings::projects::new_chat_in(app, project),
        Msg::AskDeleteProject(project) => return settings::projects::ask_delete(app, project),
        Msg::Recents { mut summaries, mut problems, empty } => {
            let closed = empty.into_iter().filter(|id| app.live.get(id).is_none());
            problems.extend(closed.filter_map(|id| app.services.library.delete(&id).err().map(|error| format!("Can't delete empty session {id}: {error}"))));
            for summary in app.live.sessions.values().filter_map(crate::live::Session::summary) {
                match summaries.iter_mut().find(|each| each.id == summary.id) {
                    Some(each) => *each = summary,
                    None => summaries.push(summary),
                }
            }
            for summary in summaries {
                let s = &mut app.shell.sidebar;
                match s.sessions.iter_mut().find(|each| each.id == summary.id) {
                    Some(each) => *each = summary,
                    None => s.sessions.push(summary),
                }
            }
            if !problems.is_empty() {
                app.notify(problems.join("; "));
            }
        }
    }
    reorder(app);
    Task::none()
}

fn own(msg: Msg) -> Message { Message::Shell(crate::shell::Msg::Sidebar(msg)) }
fn window(msg: Window) -> Message { Message::Shell(crate::shell::Msg::Window(msg)) }

/// The message opening `project`'s page.
pub fn open_project(project: &str) -> Message { own(Msg::OpenProject(project.to_owned())) }

/// The sidebar. The highlighted project lists its sessions under its row.
pub fn view(app: &App) -> Element<'_, Message> {
    let s = &app.shell.sidebar;
    let nodes = settings::peers::nodes(app);
    let projects = settings::projects::names(app);
    let plus = container(tinted(Icon::Plus, T::Label, Tone::Normal)).center(sp(Sp::Xl)).style(style::fill(C::Accent, tokens().radius(RadiusRole::Pill)));
    let new = row![plus, label("New session", T::Body, Tone::Normal).width(Fill), label("Ctrl N", T::Caption, Tone::Faint)];
    let icon = text_input::Icon { font: iced::Font::default(), code_point: '⌕', size: Some(ts(T::Body).into()), spacing: sp(Sp::S), side: text_input::Side::Left };
    let search = text_input("Search", &s.query).id(SEARCH_ID).on_input(|q| own(Msg::Search(q))).icon(icon).size(ts(T::Body)).style(style::input).padding(row_pad());
    let top = column![machine_switcher(s, &nodes), row_button(line(new), false, Message::Run("session.new".into())), search].spacing(sp(Sp::Xs));
    let header = row![label("Projects", T::Caption, Tone::Faint).width(Fill), row_action(Icon::Plus, own(Msg::NewProject))].align_y(Alignment::Center);
    let header = container(header).padding(Padding { top: sp(Sp::M), right: sp(Sp::Xs), bottom: 0.0, left: row_pad().left });
    let mut lists = Column::new().push(s.machines_open.then(|| machine_list(s, &nodes))).push(header);
    let active_session = s.active.as_deref().and_then(|id| s.session(id));
    let shown = settings::projects::shown(app).map(str::to_owned);
    let highlighted = shown.clone().or_else(|| s.active_project.clone()).or_else(|| active_session.and_then(|a| a.project.clone()));
    let query = s.query.to_lowercase();
    let terms: Vec<&str> = query.split_whitespace().collect();
    let mut visible: Vec<&String> = projects.iter().filter(|p| terms.iter().all(|t| p.to_lowercase().contains(t))).collect();
    visible.sort_by_key(|p| !s.pinned_projects.contains(*p));
    if visible.is_empty() {
        lists = lists.push(hint(if projects.is_empty() { "No projects yet" } else { "No match" }));
    }
    for project in visible {
        let on = highlighted.as_deref() == Some(project.as_str());
        let pin = s.pinned_projects.contains(project).then(|| tinted(Icon::Pin, T::Caption, Tone::Muted));
        let running = s.sessions.iter().any(|each| each.project.as_deref() == Some(project) && row_running(app, each)).then(running_indicator);
        let body = row_button(line(row![tinted(Icon::Folder, T::Body, Tone::Muted), label(project.clone(), T::Body, Tone::Normal).width(Fill), running, pin]), on, open_project(project));
        let actions = [row_action(Icon::Plus, own(Msg::NewChatIn(project.clone()))), row_action(Icon::Pin, own(Msg::ToggleProjectPin(project.clone()))), row_action(Icon::X, own(Msg::AskDeleteProject(project.clone())))];
        lists = lists.push(hover(body, row_actions(actions, on)));
        if on {
            lists = project_sessions(app, lists, project, &projects, shown.is_some());
        }
    }
    let row = |i: usize| session_row(app, &s.sessions[i], &projects, shown.is_some());
    if !s.pinned_order.is_empty() {
        lists = lists.push(header_row("Pinned")).extend(s.pinned_order.iter().map(|&i| row(i)));
    }
    lists = lists.push(header_row("Recents"));
    if s.recent_order.is_empty() {
        lists = lists.push(hint(if s.query.is_empty() { "No sessions on this machine" } else { "No match" }));
    }
    let limit = s.recents_limit();
    lists = lists.extend(s.recent_order.iter().take(limit).map(|&i| row(i)));
    let hidden = s.recent_order.len().saturating_sub(limit);
    if hidden > 0 {
        lists = lists.push(row_button(label(format!("Show {} more", hidden.min(RECENTS_PAGE)), T::Label, Tone::Muted), false, own(Msg::ShowMoreRecents)));
    }
    let hidden_bar = scrollable::Direction::Vertical(scrollable::Scrollbar::hidden());
    let list = scrollable(lists.spacing(sp(Sp::Xs) / 2.0)).direction(hidden_bar).height(Fill);
    container(column![top, list, footer(app)].spacing(sp(Sp::Xs)).padding(sp(Sp::S))).style(style::container(Surface::Side)).width(Fill).height(Fill).into()
}

fn row_running(app: &App, s: &SessionSummary) -> bool { !s.waiting && app.live.running(&s.id) }

fn project_sessions<'a>(app: &'a App, mut lists: Column<'a, Message>, project: &str, projects: &[String], on_page: bool) -> Column<'a, Message> {
    let s = &app.shell.sidebar;
    let mut sessions = s.pinned_order.iter().chain(&s.recent_order).map(|&i| &s.sessions[i]).filter(|each| each.project.as_deref() == Some(project));
    let indent = |e: Element<'a, Message>| container(e).padding(Padding::ZERO.left(sp(Sp::M)));
    let mut shown = 0;
    for session in sessions.by_ref().take(PROJECT_SESSIONS) {
        lists = lists.push(indent(session_row(app, session, projects, on_page)));
        shown += 1;
    }
    if shown == 0 {
        return lists.push(indent(hint("No sessions yet")));
    }
    let more = sessions.count();
    if more > 0 {
        lists = lists.push(indent(row_button(label(format!("All {} sessions", shown + more), T::Label, Tone::Muted), false, open_project(project))));
    }
    lists
}

fn describe(nodes: &[NodeStatus], filter: &NodeFilter) -> (String, String, bool) {
    let node_label = |n: &NodeStatus| if n.local { "This computer" } else if n.online { "Peer · online" } else { "Peer · offline" };
    match filter {
        NodeFilter::All => ("All machines".into(), "Recents from every machine".into(), true),
        NodeFilter::Node(key) => match nodes.iter().find(|n| n.key == *key) {
            Some(n) => (n.name.clone(), node_label(n).into(), n.local || n.online),
            None => (short(key).into(), "Unknown machine".into(), false),
        },
    }
}

fn machine_switcher<'a>(s: &'a State, nodes: &[NodeStatus]) -> Element<'a, Message> {
    let (name, sub, online) = describe(nodes, &s.filter);
    let bold = iced::Font { weight: iced::font::Weight::Bold, ..tokens().font(T::Body) };
    let chevron = tinted(if s.machines_open { Icon::ChevronUp } else { Icon::ChevronDown }, T::Body, Tone::Muted);
    let names = column![label(name, T::Body, Tone::Normal).font(bold), label(sub, T::Caption, Tone::Muted)].width(Fill);
    row_button(line(row![status_dot(online), names, chevron]), s.machines_open, own(Msg::ToggleMachines))
}

fn machine_list<'a>(s: &'a State, nodes: &[NodeStatus]) -> Element<'a, Message> {
    let filters = std::iter::once(NodeFilter::All).chain(nodes.iter().map(|n| NodeFilter::Node(n.key.clone())));
    let rows = filters.map(|filter| {
        let (name, sub, online) = describe(nodes, &filter);
        let (count, waiting) = s.sessions.iter().filter(|each| filter.matches(&each.node)).fold((0, 0), |(n, w), each| (n + 1, w + usize::from(each.waiting)));
        let tally = if waiting > 0 { label(format!("{waiting} need you"), T::Caption, Tone::Warn) } else { label(format!("{count} sessions"), T::Caption, Tone::Faint) };
        let names = column![label(name, T::Body, Tone::Normal), label(sub, T::Caption, Tone::Faint)].width(Fill);
        let selected = filter == s.filter;
        row_button(line(row![status_dot(online), names, tally]), selected, own(Msg::PickMachine(filter)))
    });
    let peers = button(label("Manage peers", T::Label, Tone::Normal)).on_press(own(Msg::OpenPeers)).style(style::button(ButtonKind::Ghost)).padding(row_pad());
    container(Column::with_children(rows).push(peers).spacing(sp(Sp::Xs) / 2.0)).style(style::container(Surface::Popup)).padding(sp(Sp::Xs)).into()
}

fn footer(app: &App) -> Element<'_, Message> {
    let updates = settings::updates::count(app);
    let updates = (updates > 0).then(|| footer_item(Icon::ArrowUp, "Updates", Some(label(updates.to_string(), T::Caption, Tone::Warn).into()), Message::Run("updater.open".into())));
    let meter = crate::usage::meter(app).map(|u| {
        let f = u.fraction.clamp(0.0, 1.0);
        line(row![container(meter(f)).width(sp(Sp::Xl) * 2.0), label(format!("{} {:.0}%", u.label, f * 100.0), T::Caption, Tone::Faint)]).into()
    });
    let items = column![
        updates,
        footer_item(Icon::Gauge, "Usage", meter, window(Window::OpenUsage)),
        footer_item(Icon::SlidersHorizontal, "Configs", None, window(Window::OpenConfigs(ConfigsTab::Models))),
        footer_item(Icon::Settings, "Settings", None, window(Window::OpenSettings(SettingsTab::General))),
    ];
    column![rule::horizontal(1).style(style::rule), items.spacing(sp(Sp::Xs) / 2.0)].spacing(sp(Sp::Xs)).into()
}

/// A session row with its hover actions and, while open, its "Move to project" list.
fn session_row<'a>(app: &'a App, s: &'a SessionSummary, projects: &[String], on_page: bool) -> Element<'a, Message> {
    let sidebar = &app.shell.sidebar;
    let selected = !on_page && sidebar.active.as_deref() == Some(s.id.as_str());
    let title = container(label(s.title.as_str(), T::Body, Tone::Normal).wrapping(text::Wrapping::None)).width(Fill).clip(true);
    let node = (sidebar.filter == NodeFilter::All).then(|| label(sidebar.node(app, &s.node).name, T::Caption, Tone::Faint));
    let actions = [row_action(Icon::Folder, own(Msg::ToggleMoveMenu(s.id.clone()))), row_action(Icon::Pin, own(Msg::TogglePin(s.id.clone()))), row_action(Icon::X, own(Msg::Delete(s.id.clone())))];
    let status: Option<Element<'a, Message>> = if s.waiting {
        Some(label("Needs you", T::Caption, Tone::Warn).into())
    } else if row_running(app, s) {
        Some(running_indicator())
    } else {
        None
    };
    let session = hover(row_button(line(row![title, status, node]), selected, own(Msg::OpenSession(s.id.clone()))), row_actions(actions, selected));
    if sidebar.move_menu.as_deref() != Some(s.id.as_str()) {
        return session;
    }
    let choice = |name: String, project: Option<String>| {
        let current = s.project == project;
        let check = current.then(|| tinted(Icon::Check, T::Caption, Tone::Muted));
        row_button(line(row![label(name, T::Label, Tone::Normal).width(Fill), check]), current, own(Msg::MoveTo { id: s.id.clone(), project }))
    };
    let choices = std::iter::once(choice("No project".to_owned(), None)).chain(projects.iter().map(|p| choice(p.clone(), Some(p.clone()))));
    let menu = container(Column::with_children(choices).spacing(sp(Sp::Xs) / 4.0)).padding(Padding::ZERO.left(sp(Sp::M)).bottom(sp(Sp::Xs)));
    column![session, menu].into()
}

fn row_pad() -> Padding { Padding::from([sp(Sp::Xs) * 1.75, sp(Sp::S) * 1.25]) }
fn line<'a>(r: iced::widget::Row<'a, Message>) -> iced::widget::Row<'a, Message> { r.spacing(sp(Sp::S)).align_y(Alignment::Center) }
fn row_button<'a>(content: impl Into<Element<'a, Message>>, selected: bool, on: Message) -> Element<'a, Message> {
    button(content).on_press(on).style(style::button(ButtonKind::Row { selected })).padding(row_pad()).width(Fill).into()
}
fn status_dot<'a>(online: bool) -> Element<'a, Message> {
    container(space()).width(sp(Sp::S)).height(sp(Sp::S)).style(style::fill(if online { C::Ok } else { C::Text3 }, tokens().radius(RadiusRole::Dot))).into()
}
fn row_action<'a>(glyph: Icon, on: Message) -> Element<'a, Message> { button(tinted(glyph, T::Label, Tone::Muted)).on_press(on).style(style::button(ButtonKind::Ghost)).padding(sp(Sp::Xs)).into() }
fn row_actions<'a>(actions: impl IntoIterator<Item = Element<'a, Message>>, selected: bool) -> Element<'a, Message> {
    let half = sp(Sp::Xs) / 2.0;
    let actions = container(row(actions).spacing(half)).padding(Padding::ZERO.left(half).right(half)).style(style::fill(if selected { C::Selected } else { C::Hover }, 0.0));
    container(actions).align_right(Fill).center_y(Fill).padding(pad_x(Sp::Xs)).into()
}
fn footer_item<'a>(glyph: Icon, text: &'a str, trailing: Option<Element<'a, Message>>, on: Message) -> Element<'a, Message> {
    row_button(line(row![tinted(glyph, T::Body, Tone::Muted), label(text, T::Body, Tone::Normal).width(Fill), trailing]), false, on)
}
fn header_row(text: &str) -> Element<'_, Message> { container(label(text, T::Caption, Tone::Faint)).padding(Padding::from([sp(Sp::Xs), row_pad().left]).top(sp(Sp::M))).into() }
fn hint(text: &str) -> Element<'_, Message> { container(label(text, T::Label, Tone::Faint)).padding(Padding::from([sp(Sp::Xs), row_pad().left])).into() }
fn running_indicator<'a>() -> Element<'a, Message> {
    let tip = container(label("Running", T::Caption, Tone::Normal)).padding([sp(Sp::Xs), sp(Sp::S)]).style(style::container(Surface::Tooltip));
    tooltip(tinted(Icon::LoaderCircle, T::Caption, Tone::Accent), tip, tooltip::Position::Bottom).into()
}
