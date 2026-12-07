use std::collections::BTreeSet;

use iced::widget::{Column, button, column, container, hover, operation, row, rule, scrollable::{Direction, Scrollbar}, space, text_input, tooltip};
use iced::{Alignment, Element, Fill, Padding, Task};
use omgui_contracts::session::SessionSummary;

use crate::app::{App, Message};
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::text::has_terms;
use crate::kit::theme::{ColorRole as C, LayoutRole, RadiusRole, SpaceRole as Sp, TextRole as T, pad_x, sp, text_size as ts, tokens, width};
use crate::kit::widgets::{action, dot, input, label, scrollable, text_button, tip};
use crate::settings::{self, peers::NodeStatus};
use crate::shell::palette::CommandId;
use crate::shell::windows::{ConfigsTab, Msg as Window, SettingsTab};

use super::{chat_first, picker, tiles};

pub const SEARCH_ID: &str = "omgui-sidebar-search";
pub const RECENTS_PAGE: usize = 50;
pub const PROJECT_SESSIONS: usize = 8;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum NodeFilter {
    #[default]
    All,
    Node(String),
}

impl NodeFilter {
    pub fn matches(&self, node: &str) -> bool { if let Self::Node(key) = self { key == node } else { true } }
}

#[derive(Debug, Default)]
pub struct State {
    pub pins: BTreeSet<String>,
    pub pinned_projects: BTreeSet<String>,
    query: String,
    machine: Option<NodeFilter>,
    filter: NodeFilter,
    pinned_order: Vec<String>,
    recent_order: Vec<String>,
    recents_pages: usize,
    machines_open: bool,
    move_menu: Option<String>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Search(String),
    FocusSearchAtWidth(f32),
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
}

fn listed<'a>(app: &'a App, ids: &'a [String]) -> impl Iterator<Item = &'a SessionSummary> { ids.iter().filter_map(|id| app.sessions.summary(id)) }

pub fn recents(app: &App) -> Vec<&SessionSummary> { listed(app, &app.shell.sidebar.recent_order).collect() }

impl State {
    fn recents_limit(&self) -> usize { RECENTS_PAGE * (self.recents_pages + 1) }
}

pub fn save_pin(app: &mut App, project: bool, key: &str, on: bool) {
    let set = |pins: &mut BTreeSet<String>| if on { pins.insert(key.to_owned()); } else { pins.remove(key); };
    let s = &mut app.shell.sidebar;
    set(if project { &mut s.pinned_projects } else { &mut s.pins });
    app.edit_config("pins", |config| set(if project { &mut config.pinned_projects } else { &mut config.pinned }));
}

pub fn reorder(app: &mut App) {
    let nodes = settings::peers::nodes(app);
    let s = &mut app.shell.sidebar;
    let filter = s.machine.clone().unwrap_or_else(|| nodes.iter().find(|n| n.local).map_or(NodeFilter::All, |n| NodeFilter::Node(n.key.clone())));
    if filter != s.filter {
        (s.filter, s.recents_pages) = (filter, 0);
    }
    let shared: &App = app;
    let s = &shared.shell.sidebar;
    let query = s.query.to_lowercase();
    let (mut pinned, mut recent) = (Vec::new(), Vec::new());
    for summary in shared.sessions.rows() {
        let hay = [Some(summary.title.as_str()), summary.project.as_deref(), Some(&settings::peers::name(shared, &summary.node))].into_iter().flatten().collect::<Vec<_>>().join("\n").to_lowercase();
        if s.filter.matches(&summary.node) && has_terms(&hay, &query) {
            if s.pins.contains(&summary.id) { pinned.push(summary) } else { recent.push(summary) }
        }
    }
    let newest = |a: &&SessionSummary, b: &&SessionSummary| b.updated.cmp(&a.updated).then_with(|| a.id.cmp(&b.id));
    pinned.sort_by(newest);
    recent.sort_by(newest);
    let ids = |rows: Vec<&SessionSummary>| rows.into_iter().map(|summary| summary.id.clone()).collect();
    let orders = (ids(pinned), ids(recent));
    let s = &mut app.shell.sidebar;
    (s.pinned_order, s.recent_order) = orders;
}

pub fn order(app: &App) -> Vec<String> {
    let s = &app.shell.sidebar;
    s.pinned_order.iter().chain(&s.recent_order).cloned().collect()
}

pub fn step(app: &mut App, forward: bool) -> Task<Message> {
    let order = order(app);
    if order.is_empty() {
        app.notify("No sessions yet");
        return Task::none();
    }
    let current = app.sessions.active.as_ref().and_then(|active| order.iter().position(|id| id == active.as_str()));
    let len = order.len();
    let index = match (current, forward) {
        (Some(i), true) => (i + 1) % len,
        (Some(i), false) => (i + len - 1) % len,
        (None, true) => 0,
        (None, false) => len - 1,
    };
    open_session(app, order[index].clone())
}

pub fn open_session(app: &mut App, id: String) -> Task<Message> { update(app, Msg::OpenSession(id)) }

fn select_chat(app: &mut App) -> Task<Message> {
    if app.profiles.profile.chat_first { super::open_tab(app, "chat") } else { Task::none() }
}

pub(crate) fn new_session(app: &mut App) -> Task<Message> {
    Task::batch([select_chat(app), crate::sessions::start(app, None)])
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let s = &mut app.shell.sidebar;
    match msg {
        Msg::Search(query) => s.query = query,
        Msg::FocusSearchAtWidth(available) => {
            if tiles::compact_picker_available(app) && chat_first::compact_width(super::workbench::grid_width(app, available)) {
                app.shell.picker = Some(chat_first::SESSION_PICKER);
            } else if app.shell.picker == Some(chat_first::SESSION_PICKER) {
                picker::close(app);
            }
            return operation::focus(SEARCH_ID);
        }
        Msg::ToggleMachines => s.machines_open = !s.machines_open,
        Msg::PickMachine(filter) => (s.machine, s.machines_open) = (Some(filter), false),
        Msg::OpenPeers => {
            s.machines_open = false;
            if chat_first::picker_open(app) { picker::close(app); }
            return crate::shell::windows::update(app, Window::OpenSettings(SettingsTab::Peers));
        }
        Msg::OpenSession(id) => {
            if chat_first::picker_open(app) { picker::close(app); }
            app.shell.windows.overlay = None;
            let chat = select_chat(app);
            let session = if crate::sessions::remote::is_remote(&id) { settings::peers::open_recent(app, id) } else { crate::sessions::open(app, omgui_bus::SessionId::from(id)) };
            return Task::batch([chat, session]);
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
        Msg::Delete(id) if crate::sessions::remote::is_remote(&id) => {
            app.notify("A peer's session is deleted on its own node; revoke or let the grant end to hide it");
            return Task::none();
        }
        Msg::Delete(id) => return crate::sessions::delete(app, &id),
        Msg::OpenProject(project) => {
            if chat_first::picker_open(app) { picker::close(app); }
            return settings::projects::open(app, project);
        }
        Msg::NewProject => {
            if chat_first::picker_open(app) { picker::close(app); }
            return settings::projects::new(app);
        }
        Msg::NewChatIn(project) => {
            if chat_first::picker_open(app) { picker::close(app); }
            return Task::batch([select_chat(app), settings::projects::new_chat_in(app, project)]);
        }
        Msg::AskDeleteProject(project) => {
            if chat_first::picker_open(app) { picker::close(app); }
            return settings::projects::ask_delete(app, project);
        }
    }
    reorder(app);
    Task::none()
}

fn own(msg: Msg) -> Message { Message::Shell(crate::shell::Msg::Sidebar(msg)) }
fn window(msg: Window) -> Message { Message::Shell(crate::shell::Msg::Window(msg)) }

pub fn open_project(project: &str) -> Message { own(Msg::OpenProject(project.to_owned())) }

pub(crate) fn focus_search(app: &mut App) -> Task<Message> {
    if tiles::compact_picker_available(app) && let Some(main) = app.shell.windows.main {
        return iced::window::size(main).map(|size| own(Msg::FocusSearchAtWidth(size.width)));
    }
    tiles::focus_tab(app, "sidebar").chain(operation::focus(SEARCH_ID))
}

fn search(app: &App) -> Element<'_, Message> {
    let icon = text_input::Icon { font: tokens().font(T::Body), code_point: '⌕', size: Some(ts(T::Body).into()), spacing: sp(Sp::S), side: text_input::Side::Left };
    input("Search", &app.shell.sidebar.query, T::Body, row_pad()).id(SEARCH_ID).on_input(|q| own(Msg::Search(q))).icon(icon).into()
}

pub fn view(app: &App) -> Element<'_, Message> {
    iced::widget::responsive(move |size| sidebar_at_height(app, size.height)).into()
}

fn sidebar_at_height(app: &App, height: f32) -> Element<'_, Message> {
    let profile = &app.profiles.profile;
    let compact = profile.sidebar_style.compact(profile.chat_first);
    let nodes = settings::peers::nodes(app);
    let new_session = Message::Run("session.new".into());
    let new: Element<'_, Message> = if compact {
        action("New session", ButtonKind::Accent, Some(new_session)).width(Fill).into()
    } else {
        let plus = container(tinted(Icon::Plus, T::Label, Tone::OnAccent)).center(sp(Sp::Xl)).style(style::fill(C::Accent, tokens().radius(RadiusRole::Pill)));
        let keys = app.shell.keymap.chord_for(&CommandId::from_static("session.new")).map(|c| label(c.label(app.shell.keymap.platform()), T::Caption, Tone::Faint));
        row_button(line(row![plus, label("New session", T::Body, Tone::Normal).width(Fill), keys]), false, new_session)
    };
    let gap = if compact { sp(Sp::M) } else { sp(Sp::Xs) };
    let top = column![machine_switcher(app, &nodes), new, search(app)].spacing(gap);
    let list = scrollable(sections(app, &nodes, compact)).height(Fill);
    let list = if compact { list } else { list.direction(Direction::Vertical(Scrollbar::hidden())) };
    container(column![top, list, footer(app, false, height / 4.)].spacing(gap).padding(if compact { sp(Sp::M) } else { sp(Sp::S) }))
        .style(style::container(Surface::Side)).width(Fill).height(Fill).into()
}

pub(super) fn session_picker(app: &App) -> Element<'_, Message> {
    let nodes = settings::peers::nodes(app);
    let arrange = (!app.shell.layout_locked).then(|| text_button("Arrange tiles", ButtonKind::Ghost, Some(picker::picked(Message::Run("layout.arrange.toggle".into())))));
    let top = column![search(app), machine_switcher(app, &nodes), arrange].spacing(sp(Sp::S));
    let list = scrollable(sections(app, &nodes, true)).height(Fill);
    column![top, list, footer(app, true, width(LayoutRole::BarHeight) * 2.5)].spacing(sp(Sp::S)).into()
}

fn sections<'a>(app: &'a App, nodes: &[NodeStatus], compact: bool) -> Column<'a, Message> {
    let s = &app.shell.sidebar;
    let projects = settings::projects::names(app);
    let add = tip(row_action(Icon::Plus, own(Msg::NewProject)), "New project", tooltip::Position::Bottom);
    let mut lists = column![s.machines_open.then(|| machine_list(app, nodes)), section_row("Projects", Some(add))];
    let shown = settings::projects::shown(app);
    let highlighted = shown.or(app.shell.workspace.project.as_deref())
        .or_else(|| app.sessions.active.as_ref().and_then(|id| app.sessions.summary(id.as_str())?.project.as_deref()));
    let query = s.query.to_lowercase();
    let mut visible: Vec<&String> = projects.iter().filter(|p| has_terms(&p.to_lowercase(), &query)).collect();
    visible.sort_by_key(|p| !s.pinned_projects.contains(*p));
    if visible.is_empty() { lists = lists.push(hint(if projects.is_empty() { "No projects yet" } else { "No match" })) }
    let running_projects: BTreeSet<_> = app.sessions.rows()
        .filter_map(|s| s.project.as_deref().filter(|_| row_running(app, s)))
        .collect();
    for project in visible {
        let on = highlighted == Some(project.as_str());
        let pin = s.pinned_projects.contains(project).then(|| tinted(Icon::Pin, T::Caption, Tone::Muted));
        let running = running_projects.contains(project.as_str()).then(running_indicator);
        let body = row_button(line(row![tinted(Icon::Folder, T::Body, Tone::Muted), label(project.clone(), T::Body, Tone::Normal).width(Fill), running, pin]), on, open_project(project));
        let actions = [row_action(Icon::Plus, own(Msg::NewChatIn(project.clone()))), row_action(Icon::Pin, own(Msg::ToggleProjectPin(project.clone()))), row_action(Icon::X, own(Msg::AskDeleteProject(project.clone())))];
        lists = lists.push(hover(body, row_actions(actions, on)));
        if on && !compact {
            lists = project_sessions(app, lists, project, &projects, shown.is_some());
        }
    }
    lists = lists.push(section_row("Sessions", None));
    let row = |summary| session_row(app, summary, &projects, shown.is_some(), compact);
    if !s.pinned_order.is_empty() {
        if !compact { lists = lists.push(header_row("Pinned")); }
        lists = lists.extend(listed(app, &s.pinned_order).map(row));
    }
    if !compact { lists = lists.push(header_row("Recents")); }
    append_recents(app, lists, &projects, shown.is_some(), compact).spacing(if compact { sp(Sp::Xs) } else { sp(Sp::Xs) / 2.0 }).width(Fill)
}

fn append_recents<'a>(app: &'a App, mut list: Column<'a, Message>, projects: &[String], on_page: bool, compact: bool) -> Column<'a, Message> {
    let s = &app.shell.sidebar;
    let limit = s.recents_limit();
    if s.recent_order.is_empty() {
        if compact && s.pinned_order.is_empty() {
            list = list.push(container(label("No sessions found", T::Caption, Tone::Muted)).padding(sp(Sp::S)));
        } else if !compact {
            list = list.push(hint(if s.query.is_empty() { "No sessions on this machine" } else { "No match" }));
        }
    }
    let row = |summary| session_row(app, summary, projects, on_page, compact);
    let hidden = s.recent_order.len().saturating_sub(limit);
    let more = (hidden > 0).then(|| row_button(label(format!("Show {} more", hidden.min(RECENTS_PAGE)), T::Label, Tone::Muted), false, own(Msg::ShowMoreRecents)));
    list.extend(listed(app, &s.recent_order).take(limit).map(row)).push(more)
}

fn row_running(app: &App, s: &SessionSummary) -> bool { !s.waiting && app.sessions.get(&s.id).is_some_and(crate::sessions::Session::busy) }

fn project_sessions<'a>(app: &'a App, mut lists: Column<'a, Message>, project: &str, projects: &[String], on_page: bool) -> Column<'a, Message> {
    let s = &app.shell.sidebar;
    let mut sessions = listed(app, &s.pinned_order).chain(listed(app, &s.recent_order)).filter(|each| each.project.as_deref() == Some(project));
    let indent = |e: Element<'a, Message>| container(e).padding(Padding::ZERO.left(sp(Sp::M)));
    let mut shown = 0;
    for session in sessions.by_ref().take(PROJECT_SESSIONS) {
        lists = lists.push(indent(session_row(app, session, projects, on_page, false)));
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

fn describe(app: &App, nodes: &[NodeStatus], filter: &NodeFilter) -> (String, String, bool) {
    let node_label = |n: &NodeStatus| if n.local { "This computer" } else if n.online { "Peer · online" } else { "Peer · offline" };
    match filter {
        NodeFilter::All => ("All machines".into(), "Recents from every machine".into(), true),
        NodeFilter::Node(key) => match nodes.iter().find(|n| n.key == *key) {
            Some(n) => (n.name.clone(), node_label(n).into(), n.local || n.online),
            None => (settings::peers::name(app, key), "Unknown machine".into(), false),
        },
    }
}

fn machine_switcher<'a>(app: &'a App, nodes: &[NodeStatus]) -> Element<'a, Message> {
    let s = &app.shell.sidebar;
    let (name, sub, online) = describe(app, nodes, &s.filter);
    let bold = iced::Font { weight: iced::font::Weight::Bold, ..tokens().font(T::Body) };
    let chevron = tinted(if s.machines_open { Icon::ChevronUp } else { Icon::ChevronDown }, T::Body, Tone::Muted);
    let names = column![label(name, T::Body, Tone::Normal).font(bold), label(sub, T::Caption, Tone::Muted)].width(Fill);
    row_button(line(row![status_dot(online), names, chevron]), s.machines_open, own(Msg::ToggleMachines))
}

fn machine_list<'a>(app: &'a App, nodes: &[NodeStatus]) -> Element<'a, Message> {
    let s = &app.shell.sidebar;
    let filters = std::iter::once(NodeFilter::All).chain(nodes.iter().map(|n| NodeFilter::Node(n.key.clone())));
    let rows = filters.map(|filter| {
        let (name, sub, online) = describe(app, nodes, &filter);
        let (count, waiting) = app.sessions.rows().filter(|each| filter.matches(&each.node)).fold((0, 0), |(n, w), each| (n + 1, w + usize::from(each.waiting)));
        let tally = if waiting > 0 { label(format!("{waiting} need you"), T::Caption, Tone::Warn) } else { label(format!("{count} sessions"), T::Caption, Tone::Faint) };
        let names = column![label(name, T::Body, Tone::Normal), label(sub, T::Caption, Tone::Faint)].width(Fill);
        let selected = filter == s.filter;
        row_button(line(row![status_dot(online), names, tally]), selected, own(Msg::PickMachine(filter)))
    });
    let peers = button(label("Manage peers", T::Label, Tone::Normal)).on_press(own(Msg::OpenPeers)).style(style::button(ButtonKind::Ghost)).padding(row_pad());
    container(Column::with_children(rows).push(peers).spacing(sp(Sp::Xs) / 2.0)).style(style::container(Surface::Popup)).padding(sp(Sp::Xs)).into()
}

fn footer(app: &App, in_picker: bool, usage_height: f32) -> Element<'_, Message> {
    let choose = |message| if in_picker { picker::picked(message) } else { message };
    let quiet = ButtonKind::Ghost;
    let usage = crate::usage::compact(app, choose(window(Window::OpenUsage)), usage_height);
    let chord = app.shell.keymap.chord_for(&CommandId::from_static("palette.toggle"))
        .map(|chord| label(chord.label(app.shell.keymap.platform()), T::Caption, Tone::Muted));
    let cmd = line(row![tinted(Icon::Search, T::Body, Tone::Muted), label("Commands", T::Label, Tone::Normal).width(Fill), chord]);
    let commands = button(cmd).width(Fill).padding(style::button_padding(ButtonKind::Secondary, [sp(Sp::Xs), sp(Sp::S)]))
        .style(style::button(ButtonKind::Secondary)).on_press(choose(Message::Run("palette.toggle".into())));
    let utility = |icon, name, count, on| {
        let badge = (count > 0).then(|| label(format!("{count}"), T::Caption, Tone::Warn));
        let mark = row![tinted(icon, T::Body, Tone::Muted), badge].align_y(Alignment::Center).spacing(sp(Sp::Xs));
        let content = column![mark, label(name, T::Caption, Tone::Normal)].spacing(sp(Sp::Xs)).width(Fill).align_x(Alignment::Center);
        button(content).padding(sp(Sp::Xs)).width(Fill).style(style::button(quiet)).on_press(choose(on))
    };
    let utilities = row![
        utility(Icon::ArrowUp, "Updates", settings::updates::count(app), Message::Run("updater.open".into())),
        utility(Icon::SlidersHorizontal, "Configs", 0, window(Window::OpenConfigs(ConfigsTab::Models))),
        utility(Icon::Settings, "Settings", 0, window(Window::OpenSettings(SettingsTab::General))),
    ].spacing(sp(Sp::Xs));
    column![rule::horizontal(1).style(style::rule), usage, commands, utilities].spacing(sp(Sp::Xs)).width(Fill).into()
}

fn session_row<'a>(app: &'a App, s: &'a SessionSummary, projects: &[String], on_page: bool, compact: bool) -> Element<'a, Message> {
    let sidebar = &app.shell.sidebar;
    let shown = app.sessions.is_active(&s.id) || (crate::shell::screen_is(app, "peers") && app.sessions.get(&s.id).is_some_and(|open| open.remote().is_some()));
    let selected = !on_page && shown;
    let title = chat_first::session_title(&s.title, compact && selected);
    let node = (sidebar.filter == NodeFilter::All).then(|| label(settings::peers::node(app, &s.node).name, T::Caption, Tone::Faint));
    let actions = [row_action(Icon::Folder, own(Msg::ToggleMoveMenu(s.id.clone()))), row_action(Icon::Pin, own(Msg::TogglePin(s.id.clone()))), row_action(Icon::X, own(Msg::Delete(s.id.clone())))];
    let status: Option<Element<'a, Message>> = if s.waiting {
        Some(label("Needs you", T::Caption, Tone::Warn).into())
    } else if row_running(app, s) {
        Some(running_indicator())
    } else {
        None
    };
    let body = if compact {
        let project = s.project.as_deref().map(chat_first::session_project);
        let marker = if s.waiting { Some(dot(Tone::Warn)) }
            else { status.or_else(|| sidebar.pins.contains(&s.id).then(|| tinted(Icon::Pin, T::Caption, Tone::Muted).into())) };
        let content = line(row![column![title, project].width(Fill), marker, node]);
        crate::kit::widgets::row_button(content, selected, own(Msg::OpenSession(s.id.clone())))
    } else {
        row_button(line(row![title, status, node]), selected, own(Msg::OpenSession(s.id.clone())))
    };
    let session = hover(body, row_actions(actions, selected));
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
fn section_row<'a>(text: &'a str, action: Option<Element<'a, Message>>) -> Element<'a, Message> {
    let title = row![label(text, T::Label, Tone::Muted).width(Fill), action].align_y(Alignment::Center);
    container(title).padding(Padding::ZERO.top(sp(Sp::M)).left(row_pad().left).right(sp(Sp::Xs))).into()
}
fn header_row(text: &str) -> Element<'_, Message> { container(label(text, T::Caption, Tone::Faint)).padding(Padding::from([sp(Sp::Xs), row_pad().left]).top(sp(Sp::M))).into() }
fn hint(text: &str) -> Element<'_, Message> { container(label(text, T::Label, Tone::Faint)).padding(Padding::from([sp(Sp::Xs), row_pad().left])).into() }
fn running_indicator<'a>() -> Element<'a, Message> {
    tip(tinted(Icon::LoaderCircle, T::Caption, Tone::Accent), "Running", tooltip::Position::Bottom)
}
