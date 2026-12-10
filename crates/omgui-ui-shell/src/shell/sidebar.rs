use std::collections::BTreeSet;

use omgui_ui_core::shell::{picker, sidebar::*};
use omgui_ui_profiles::profiles::StateAccess as _;
use omgui_ui_session::sessions::{self, StateAccess as _};

use iced::widget::{Column, Space, button, column, container, hover, operation, row, rule, scrollable::{Direction, Scrollbar}, space, text, text_input, tooltip};
use iced::{Alignment, Element, Fill, Padding, Shrink, Task};
use omgui_contracts_base::session::SessionSummary;

use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::icons::{Icon, painted, tinted};
use omgui_ui_kit::style::{self, ButtonKind, Surface, Tone};
use omgui_ui_kit::text::has_terms;
use omgui_ui_kit::theme::{ColorRole as C, LayoutRole, RadiusRole, SpaceRole as Sp, TextRole as T, pad_x, sp, text_size as ts, tokens, width};
use omgui_ui_kit::widgets::{action, button_icon, button_label, dot, field, height_responsive, input, label, new_session as new_session_button, plain, scrollable, sidebar_list, spinner, text_button, tip};
use omgui_ui_settings::settings::{self, peers::NodeStatus};
use omgui_ui_core::shell::palette::CommandId;
use omgui_ui_core::shell::windows::{ConfigsTab, Msg as Window, SettingsTab};
use omgui_ui_usage::usage;

use super::{chat_first, tiles};

const RENAME_ID: &str = "omgui-sidebar-rename";

fn listed<'a>(app: &'a App, ids: &'a [String]) -> impl Iterator<Item = &'a SessionSummary> { ids.iter().filter_map(|id| app.sessions().summary(id)) }

pub fn recents(app: &App) -> Vec<&SessionSummary> { listed(app, &app.shell.sidebar.recent_order).collect() }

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
    for summary in shared.sessions().rows() {
        if !s.show_delegated && shared.sessions().is_attached_delegation(&summary.id) { continue }
        let hay = [Some(summary.title.as_str()), summary.project.as_deref(), Some(&omgui_ui_session::sessions::remote::peer_name(shared, &summary.node))].into_iter().flatten().collect::<Vec<_>>().join("\n").to_lowercase();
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

pub fn step(app: &mut App, forward: bool) -> Task<Message> {
    let order = order(app);
    if order.is_empty() {
        app.notify("No sessions yet");
        return Task::none();
    }
    let current = app.sessions().active.as_ref().and_then(|active| order.iter().position(|id| id == active.as_str()));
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
    if app.profiles().profile.chat_first { super::open_tab(app, "chat", true) } else { Task::none() }
}

pub fn new_session(app: &mut App) -> Task<Message> {
    Task::batch([select_chat(app), sessions::start(app, None)])
}

pub(super) fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let s = &mut app.shell.sidebar;
    match msg {
        Msg::Search(query) => s.query = query,
        Msg::FocusSearchAtWidth(available) => {
            if tiles::compact_picker_available(app) && chat_first::compact_width(super::workbench::grid_width(app, available)) {
                app.shell.picker = Some(chat_first::SESSION_PICKER);
                return operation::focus(SEARCH_ID);
            }
            if app.shell.picker == Some(chat_first::SESSION_PICKER) { picker::close(app); }
            return tiles::focus_tab(app, "sidebar").chain(operation::focus(SEARCH_ID));
        }
        Msg::ToggleMachines => s.machines_open = !s.machines_open,
        Msg::CloseMachines => { s.machines_open = false; return Task::none(); }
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
            let session = if sessions::remote::is_remote(&id) { settings::peers::open_recent(app, id) } else { sessions::open(app, omgui_bus::SessionId::from(id)) };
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
        Msg::ShowDelegated(show) => (s.show_delegated, s.recents_pages) = (show, 0),
        Msg::ToggleMoveMenu { id, nested } => {
            let row = (id, nested);
            s.move_menu = (s.move_menu.as_ref() != Some(&row)).then_some(row);
            return Task::none();
        }
        Msg::MoveTo { id, project } => {
            s.move_menu = None;
            return settings::projects::move_session(app, id, project);
        }
        Msg::StartRename(target) if s.rename.as_ref().is_none_or(|r| !r.saving) => {
            let name = match &target {
                RenameTarget::Session(id) if !omgui_ui_session::sessions::remote::is_remote(id) => app.sessions().summary(id).map(|row| row.title.clone()),
                RenameTarget::Project(name) => Some(name.clone()),
                _ => None,
            };
            if let Some(name) = name {
                app.shell.sidebar.rename = Some(Rename { target, name, saving: false });
                return iced::widget::operation::focus(RENAME_ID);
            }
            return Task::none();
        }
        Msg::RenameInput(name) => {
            if let Some(draft) = s.rename.as_mut().filter(|r| !r.saving) { draft.name = name; }
            return Task::none();
        }
        Msg::CancelRename if s.rename.as_ref().is_some_and(|r| !r.saving) => {
            s.rename = None;
            return Task::none();
        }
        Msg::SaveRename => {
            let Some(draft) = s.rename.as_ref().filter(|r| r.can_save()) else { return Task::none() };
            if let RenameTarget::Project(from) = &draft.target {
                let (from, to) = (from.clone(), draft.name.trim().to_owned());
                return settings::projects::rename(app, from, to);
            }
            let Some(Rename { target: RenameTarget::Session(id), name, .. }) = s.rename.take() else { return Task::none() };
            return omgui_ui_lifecycle::sessions::rename(app, &omgui_bus::SessionId::from(id), &name);
        }
        Msg::StartRename(_) | Msg::CancelRename => return Task::none(),
        Msg::Delete(id) if omgui_ui_session::sessions::remote::is_remote(&id) => {
            app.notify("A peer's session is deleted on its own node; revoke or let the grant end to hide it");
            return Task::none();
        }
        Msg::Delete(id) => {
            s.done.remove(&id);
            return sessions::delete(app, &id);
        }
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
        Msg::OpenNotes(project) => {
            if chat_first::picker_open(app) { picker::close(app); }
            return settings::projects::notes::open(app, project);
        }
        Msg::AskDeleteProject(project) => {
            if chat_first::picker_open(app) { picker::close(app); }
            return settings::projects::ask_delete(app, project);
        }
    }
    reorder(app);
    Task::none()
}

fn own(msg: Msg) -> Message { Message::Shell(omgui_ui_core::shell::Msg::Sidebar(msg)) }
fn window(msg: Window) -> Message { Message::Shell(omgui_ui_core::shell::Msg::Window(msg)) }

pub(super) fn open_project(project: &str) -> Message { own(Msg::OpenProject(project.to_owned())) }

pub fn focus_search(app: &mut App) -> Task<Message> {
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
    height_responsive(move |height| sidebar_at_height(app, height))
}

fn sidebar_at_height(app: &App, height: f32) -> Element<'_, Message> {
    let profile = &app.profiles().profile;
    let compact = profile.sidebar_style.compact(profile.chat_first);
    let nodes = settings::peers::nodes(app);
    let new = Some(Message::Run("session.new".into()));
    let new: Element<'_, Message> = if compact {
        action("New session", ButtonKind::Accent, new).width(Fill).into()
    } else {
        let shortcut = app.shell.keymap.chord_for(&CommandId::from_static("session.new")).map(|c| c.label(app.shell.keymap.platform()));
        new_session_button(shortcut, new)
    };
    let gap = if compact { sp(Sp::M) } else { sp(Sp::Xs) };
    let top = column![machine_switcher(app, &nodes), new, search(app), app.shell.sidebar.rename.as_ref().map(rename_view)].spacing(gap);
    let list = sections(app, compact);
    let usage_height = height / 4.;
    let usage = (!compact).then(|| column![
        rule::horizontal(1).style(style::rule),
        usage::compact(app, window(Window::OpenUsage), usage_height, profile.show_usage_summary),
    ].spacing(sp(Sp::Xs)));
    let list = scrollable(list).height(Fill);
    let list = if compact { list } else { list.direction(Direction::Vertical(Scrollbar::hidden())) };
    let footer = if compact { compact_footer(app, false, usage_height) } else { footer(app) };
    let padding = style::surface_padding(Surface::Side, if compact { sp(Sp::M) } else { sp(Sp::S) });
    container(column![top, sidebar_list(list), usage, footer].spacing(gap).padding(padding))
        .style(style::container(Surface::Side)).width(Fill).height(Fill).into()
}

pub(super) fn session_picker(app: &App) -> Element<'_, Message> {
    let nodes = settings::peers::nodes(app);
    let arrange = (!app.shell.layout_locked).then(|| text_button("Arrange tiles", ButtonKind::Ghost, Some(picker::picked(Message::Run("layout.arrange.toggle".into())))));
    let top = column![search(app), machine_switcher(app, &nodes), arrange, app.shell.sidebar.rename.as_ref().map(rename_view)].spacing(sp(Sp::S));
    let list = scrollable(sections(app, true)).height(Fill);
    column![top, sidebar_list(list), compact_footer(app, true, width(LayoutRole::BarHeight) * 2.5)].spacing(sp(Sp::S)).into()
}

fn sections(app: &App, compact: bool) -> Column<'_, Message> {
    let s = &app.shell.sidebar;
    let projects = settings::projects::names(app);
    let add = tip(row_action(Icon::Plus, own(Msg::NewProject)), "New project", tooltip::Position::Bottom);
    let mut lists = column![section_row("Projects", Some(add))];
    let shown = settings::projects::shown(app);
    let highlighted = shown.or(app.shell.workspace.project.as_deref())
        .or_else(|| app.sessions().active.as_ref().and_then(|id| app.sessions().summary(id.as_str())?.project.as_deref()));
    let query = s.query.to_lowercase();
    let mut visible: Vec<&String> = projects.iter().filter(|p| has_terms(&p.to_lowercase(), &query)).collect();
    visible.sort_by_key(|p| !s.pinned_projects.contains(*p));
    if visible.is_empty() { lists = lists.push(hint(if projects.is_empty() { "No projects yet" } else { "No match" })) }
    let running_projects: BTreeSet<_> = if visible.is_empty() {
        BTreeSet::new()
    } else {
        app.sessions().rows().filter_map(|s| s.project.as_deref().filter(|_| row_running(app, s))).collect()
    };
    for project in visible {
        let on = highlighted == Some(project.as_str());
        let kind = ButtonKind::Row { selected: on };
        let pin = s.pinned_projects.contains(project).then(|| button_icon(Icon::Pin, T::Caption, Tone::Muted, kind));
        let done = || s.done.iter().any(|id| app.sessions().summary(id).is_some_and(|each| each.project.as_deref() == Some(project)));
        let status = if running_projects.contains(project.as_str()) { Some(running_indicator()) } else if done() { Some(done_indicator()) } else { None };
        let title = container(plain(project.clone(), T::Body).wrapping(text::Wrapping::None)).width(Fill).clip(true);
        let body = row_button(line(row![button_icon(Icon::Folder, T::Body, Tone::Muted, kind), title, status, pin]), on, open_project(project));
        let actions = [row_action(Icon::Plus, own(Msg::NewChatIn(project.clone()))), row_action(Icon::FileText, own(Msg::OpenNotes(project.clone()))), rename_action("Rename project", RenameTarget::Project(project.clone())), row_action(Icon::Pin, own(Msg::ToggleProjectPin(project.clone()))), row_action(Icon::X, own(Msg::AskDeleteProject(project.clone())))];
        lists = lists.push(hover(body, row_actions(actions, on)));
        if on {
            lists = project_sessions(app, lists, project, &projects, shown.is_some(), compact);
        }
    }
    lists = lists.push(section_row("Sessions", None));
    let row = |summary| session_row(app, summary, &projects, shown.is_some(), compact, false);
    if !s.pinned_order.is_empty() {
        if !compact { lists = lists.push(header_row("Pinned")); }
        lists = lists.extend(listed(app, &s.pinned_order).map(row));
    }
    if !compact { lists = lists.push(header_row("Recents")); }
    if s.show_delegated || app.sessions().rows().any(|session| s.filter.matches(&session.node) && app.sessions().is_attached_delegation(&session.id)) {
        lists = lists.push(container(iced::widget::checkbox(s.show_delegated).label("Show delegated sessions").font(tokens().font(T::Body))
            .on_toggle(|show| own(Msg::ShowDelegated(show)))).padding(Padding::from([sp(Sp::Xs), row_pad().left])));
    }
    if s.recent_order.is_empty() {
        if compact && s.pinned_order.is_empty() {
            lists = lists.push(container(label("No sessions found", T::Caption, Tone::Muted)).padding(sp(Sp::S)));
        } else if !compact {
            lists = lists.push(hint(if s.query.is_empty() { "No sessions on this machine" } else { "No match" }));
        }
    }
    let limit = s.recents_limit();
    let hidden = s.recent_order.len().saturating_sub(limit);
    let more = (hidden > 0).then(|| row_button(button_label(format!("Show {} more", hidden.min(RECENTS_PAGE)), T::Label, Tone::Muted, ButtonKind::Row { selected: false }), false, own(Msg::ShowMoreRecents)));
    lists.extend(listed(app, &s.recent_order).take(limit).map(row)).push(more)
        .spacing(if compact { sp(Sp::Xs) } else { sp(Sp::Xs) / 2.0 }).width(Fill)
}

fn row_running(app: &App, s: &SessionSummary) -> bool { !s.waiting && app.sessions().get(&s.id).is_some_and(sessions::Session::busy) }

fn project_sessions<'a>(app: &'a App, mut lists: Column<'a, Message>, project: &str, projects: &[String], on_page: bool, compact: bool) -> Column<'a, Message> {
    let s = &app.shell.sidebar;
    let mut sessions = listed(app, &s.pinned_order).chain(listed(app, &s.recent_order)).filter(|each| each.project.as_deref() == Some(project));
    let indent = |e: Element<'a, Message>| container(e).padding(Padding::ZERO.left(sp(Sp::M)));
    let mut shown = 0;
    for session in sessions.by_ref().take(PROJECT_SESSIONS) {
        lists = lists.push(indent(session_row(app, session, projects, on_page, compact, true)));
        shown += 1;
    }
    if shown == 0 {
        return lists.push(indent(hint("No sessions yet")));
    }
    let more = sessions.count();
    if more > 0 {
        lists = lists.push(indent(row_button(button_label(format!("All {} sessions", shown + more), T::Label, Tone::Muted, ButtonKind::Row { selected: false }), false, open_project(project))));
    }
    lists
}

fn describe(app: &App, nodes: &[NodeStatus], filter: &NodeFilter) -> (String, String, bool) {
    let node_label = |n: &NodeStatus| if n.local { "This computer" } else if n.online { "Peer · online" } else { "Peer · offline" };
    match filter {
        NodeFilter::All => ("All machines".into(), "Recents from every machine".into(), true),
        NodeFilter::Node(key) => match nodes.iter().find(|n| n.key == *key) {
            Some(n) => (n.name.clone(), node_label(n).into(), n.local || n.online),
            None => (omgui_ui_session::sessions::remote::peer_name(app, key), "Unknown machine".into(), false),
        },
    }
}

fn machine_switcher<'a>(app: &'a App, nodes: &[NodeStatus]) -> Element<'a, Message> {
    let s = &app.shell.sidebar;
    let (name, sub, online) = describe(app, nodes, &s.filter);
    let bold = iced::Font { weight: iced::font::Weight::Bold, ..tokens().font(T::Body) };
    let kind = ButtonKind::Row { selected: s.machines_open };
    let chevron = button_icon(if s.machines_open { Icon::ChevronUp } else { Icon::ChevronDown }, T::Body, Tone::Muted, kind);
    let names = column![plain(name, T::Body).font(bold), button_label(sub, T::Caption, Tone::Muted, kind)].width(Fill);
    let trigger = row_button(line(row![status_dot(online), names, chevron]), s.machines_open, own(Msg::ToggleMachines));
    omgui_ui_kit::widgets::popover(trigger, s.machines_open.then(|| machine_list(app, nodes)))
        .on_dismiss(own(Msg::CloseMachines)).into()
}

fn machine_list<'a>(app: &'a App, nodes: &[NodeStatus]) -> Element<'a, Message> {
    let s = &app.shell.sidebar;
    let filters = std::iter::once(NodeFilter::All).chain(nodes.iter().map(|n| NodeFilter::Node(n.key.clone())));
    let rows = filters.map(|filter| {
        let (name, sub, online) = describe(app, nodes, &filter);
        let (count, waiting) = app.sessions().rows()
            .filter(|each| filter.matches(&each.node) && (s.show_delegated || !app.sessions().is_attached_delegation(&each.id)))
            .fold((0, 0), |(n, w), each| (n + 1, w + usize::from(each.waiting)));
        let selected = filter == s.filter;
        let kind = ButtonKind::Row { selected };
        let tally = if waiting > 0 {
            label(format!("{waiting} {} you", if waiting == 1 { "needs" } else { "need" }), T::Caption, Tone::Warn)
        } else {
            button_label(format!("{count} {}", if count == 1 { "session" } else { "sessions" }), T::Caption, Tone::Faint, kind)
        };
        let names = column![plain(name, T::Body), button_label(sub, T::Caption, Tone::Faint, kind)].width(Fill);
        row_button(line(row![status_dot(online), names, tally]), selected, own(Msg::PickMachine(filter)))
    });
    let peers = button(button_label("Manage peers", T::Label, Tone::Normal, ButtonKind::Ghost)).on_press(own(Msg::OpenPeers)).style(style::button(ButtonKind::Ghost)).padding(style::button_padding(ButtonKind::Ghost, row_pad()));
    let help = column![
        rule::horizontal(1).style(style::rule),
        header_row("Help"),
        footer_item(Icon::ExternalLink, "Getting started", None, Message::Run("help.start".into())),
        footer_item(Icon::ExternalLink, "User documentation", None, Message::Run("help.docs".into())),
        footer_item(Icon::Search, "Keyboard shortcuts", None, Message::Run("keymap.show".into())),
    ].spacing(sp(Sp::Xs) / 2.0);
    let list = Column::with_children(rows).push(peers).push(help).spacing(sp(Sp::Xs) / 2.0);
    container(scrollable(list).height(Shrink)).width(Fill).padding(style::surface_padding(Surface::Popup, sp(Sp::Xs)))
        .style(style::container(Surface::Popup)).into()
}

fn footer(app: &App) -> Element<'_, Message> {
    let updates = settings::updates::count(app);
    let updates = (updates > 0).then(|| footer_item(Icon::ArrowUp, "Updates", Some(label(updates.to_string(), T::Caption, Tone::Warn).into()), Message::Run("updater.open".into())));
    let items = column![
        updates,
        footer_item(Icon::SlidersHorizontal, "Configs", None, window(Window::OpenConfigs(ConfigsTab::Models))),
        footer_item(Icon::Settings, "Settings", None, window(Window::OpenSettings(SettingsTab::General))),
    ];
    column![rule::horizontal(1).style(style::rule), items.spacing(sp(Sp::Xs) / 2.0)].spacing(sp(Sp::Xs)).into()
}

fn compact_footer(app: &App, in_picker: bool, usage_height: f32) -> Element<'_, Message> {
    let choose = |message| if in_picker { picker::picked(message) } else { message };
    let quiet = ButtonKind::Ghost;
    let usage = usage::compact(app, choose(window(Window::OpenUsage)), usage_height, app.profiles().profile.show_usage_summary);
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

fn session_row<'a>(app: &'a App, s: &'a SessionSummary, projects: &[String], on_page: bool, compact: bool, nested: bool) -> Element<'a, Message> {
    let sidebar = &app.shell.sidebar;
    let shown = app.sessions().is_active(&s.id) || (omgui_ui_core::shell::screen_is(app, "peers") && app.sessions().get(&s.id).is_some_and(|open| open.remote().is_some()));
    let selected = !on_page && shown;
    let title: Element<'a, Message> = if compact {
        chat_first::session_title(&s.title, selected).into()
    } else {
        container(plain(s.title.as_str(), T::Body).wrapping(text::Wrapping::None)).width(Fill).clip(true).into()
    };
    let node = (sidebar.filter == NodeFilter::All).then(|| button_label(settings::peers::node(app, &s.node).name, T::Caption, Tone::Faint, ButtonKind::Row { selected }));
    let rename = (!sessions::remote::is_remote(&s.id)).then(|| rename_action("Rename chat", RenameTarget::Session(s.id.clone())));
    let actions = [Some(row_action(Icon::Folder, own(Msg::ToggleMoveMenu { id: s.id.clone(), nested }))), rename, Some(row_action(Icon::Pin, own(Msg::TogglePin(s.id.clone())))), Some(row_action(Icon::X, own(Msg::Delete(s.id.clone()))))];
    let status: Option<Element<'a, Message>> = if s.waiting {
        Some(if compact { dot(Tone::Warn) } else { label("Needs you", T::Caption, Tone::Warn).into() })
    } else if row_running(app, s) {
        Some(running_indicator())
    } else if sidebar.done.contains(&s.id) {
        Some(done_indicator())
    } else {
        None
    };
    let content = if compact {
        let project = s.project.as_deref().filter(|_| !nested).map(chat_first::session_project);
        let marker = status.or_else(|| sidebar.pins.contains(&s.id).then(|| tinted(Icon::Pin, T::Caption, Tone::Muted).into()));
        line(row![column![title, project].width(Fill), marker, node])
    } else {
        line(row![title, status, node])
    };
    let body = row_button(content, selected, own(Msg::OpenSession(s.id.clone())));
    let session = hover(body, row_actions(actions.into_iter().flatten(), selected));
    if !sidebar.move_menu.as_ref().is_some_and(|(id, inline)| id == &s.id && *inline == nested) {
        return session;
    }
    let choice = |name: String, project: Option<String>| {
        let current = s.project == project;
        let check = current.then(|| button_icon(Icon::Check, T::Caption, Tone::Muted, ButtonKind::Row { selected: current }));
        row_button(line(row![plain(name, T::Label).width(Fill), check]), current, own(Msg::MoveTo { id: s.id.clone(), project }))
    };
    let choices = std::iter::once(choice("No project".to_owned(), None)).chain(projects.iter().map(|p| choice(p.clone(), Some(p.clone()))));
    let menu = container(Column::with_children(choices).spacing(sp(Sp::Xs) / 4.0)).padding(Padding::ZERO.left(sp(Sp::M)).bottom(sp(Sp::Xs)));
    column![session, menu].into()
}

fn rename_action(hint: &'static str, target: RenameTarget) -> Element<'static, Message> {
    tip(row_action(Icon::Pencil, own(Msg::StartRename(target))), hint, tooltip::Position::Top)
}

fn rename_view(draft: &Rename) -> Element<'_, Message> {
    let heading = match draft.target { RenameTarget::Project(_) => "Rename project", RenameTarget::Session(_) => "Rename chat" };
    let save = draft.can_save().then(|| own(Msg::SaveRename));
    let input = field("Name", &draft.name, |name| own(Msg::RenameInput(name))).id(RENAME_ID).on_submit_maybe(save.clone());
    let actions = row![Space::new().width(Fill), action("Cancel", ButtonKind::Ghost, (!draft.saving).then(|| own(Msg::CancelRename))),
        action(if draft.saving { "Renaming…" } else { "Rename" }, ButtonKind::Primary, save)].spacing(sp(Sp::Xs));
    container(column![plain(heading, T::Body), input, actions].spacing(sp(Sp::Xs)))
        .padding(style::surface_padding(Surface::Card, sp(Sp::S))).style(style::container(Surface::Card)).into()
}

fn row_pad() -> Padding { Padding::from([sp(Sp::Xs) * 1.75, sp(Sp::S) * 1.25]) }
fn line<'a>(r: iced::widget::Row<'a, Message>) -> iced::widget::Row<'a, Message> { r.spacing(sp(Sp::S)).align_y(Alignment::Center) }
fn row_button<'a>(content: impl Into<Element<'a, Message>>, selected: bool, on: Message) -> Element<'a, Message> {
    let kind = ButtonKind::Row { selected };
    button(content).on_press(on).style(style::button(kind)).padding(style::button_padding(kind, row_pad())).width(Fill).into()
}
fn status_dot<'a>(online: bool) -> Element<'a, Message> {
    container(space()).width(sp(Sp::S)).height(sp(Sp::S)).style(style::fill(if online { C::Ok } else { C::Text3 }, tokens().radius(RadiusRole::Dot))).into()
}
fn row_action<'a>(glyph: Icon, on: Message) -> Element<'a, Message> {
    let kind = ButtonKind::Ghost;
    button(button_icon(glyph, T::Label, Tone::Muted, kind)).on_press(on).style(style::button(kind)).padding(style::button_padding(kind, sp(Sp::Xs))).into()
}
fn row_actions<'a>(actions: impl IntoIterator<Item = Element<'a, Message>>, selected: bool) -> Element<'a, Message> {
    let half = sp(Sp::Xs) / 2.0;
    let actions = container(row(actions).spacing(half)).padding(Padding::ZERO.left(half).right(half)).style(style::fill(if selected { C::Selected } else { C::Hover }, 0.0));
    container(actions).align_right(Fill).center_y(Fill).padding(pad_x(Sp::Xs)).into()
}
fn footer_item<'a>(glyph: Icon, text: &'a str, trailing: Option<Element<'a, Message>>, on: Message) -> Element<'a, Message> {
    row_button(line(row![button_icon(glyph, T::Body, Tone::Muted, ButtonKind::Row { selected: false }), plain(text, T::Body).width(Fill), trailing]), false, on)
}
fn section_row<'a>(text: &'a str, action: Option<Element<'a, Message>>) -> Element<'a, Message> {
    let title = row![label(text, T::Label, Tone::Muted).width(Fill), action].align_y(Alignment::Center);
    container(title).padding(Padding::ZERO.top(sp(Sp::M)).left(row_pad().left).right(sp(Sp::Xs))).into()
}
fn header_row(text: &str) -> Element<'_, Message> { container(label(text, T::Caption, Tone::Faint)).padding(Padding::from([sp(Sp::Xs), row_pad().left]).top(sp(Sp::M))).into() }
fn hint(text: &str) -> Element<'_, Message> { container(label(text, T::Label, Tone::Faint)).padding(Padding::from([sp(Sp::Xs), row_pad().left])).into() }
fn running_indicator<'a>() -> Element<'a, Message> { tip(spinner(T::Caption), "Running", tooltip::Position::Bottom) }
fn done_indicator<'a>() -> Element<'a, Message> { tip(painted(Icon::CircleCheck, T::Caption, C::Done), "Done", tooltip::Position::Bottom) }
