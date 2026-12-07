use omgui_ui_core::shell::sidebar::*;
use omgui_ui_session::sessions::StateAccess as _;

use iced::widget::{Column, Space, button, column, container, hover, row, rule, scrollable, space, text, text_input, tooltip};
use iced::{Alignment, Element, Fill, Padding, Shrink, Task};
use omgui_contracts_base::session::SessionSummary;

use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::icons::{Icon, painted};
use omgui_ui_kit::style::{self, ButtonKind, Surface, Tone};
use omgui_ui_kit::text::has_terms;
use omgui_ui_kit::theme::{ColorRole as C, LayoutRole, RadiusRole, SpaceRole as Sp, TextRole as T, pad_x, sp, text_size as ts, tokens, width};
use omgui_ui_kit::widgets::{action, button_icon, button_label, field, height_responsive, label, new_session, plain, scrollbar_width, sidebar_list, spinner, tip};
use omgui_ui_settings::settings::{self, peers::NodeStatus};
use omgui_ui_core::shell::palette::CommandId;
use omgui_ui_core::shell::windows::{ConfigsTab, Msg as Window, SettingsTab};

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
            app.shell.windows.overlay = None;
            return if omgui_ui_session::sessions::remote::is_remote(&id) { settings::peers::open_recent(app, id) } else { omgui_ui_session::sessions::open(app, omgui_bus::SessionId::from(id)) };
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
        Msg::ToggleMoveMenu(id) => {
            s.move_menu = (s.move_menu.as_deref() != Some(id.as_str())).then_some(id);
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
            return omgui_ui_session::sessions::delete(app, &id);
        }
        Msg::OpenProject(project) => return settings::projects::open(app, project),
        Msg::NewProject => return settings::projects::new(app),
        Msg::NewChatIn(project) => return settings::projects::new_chat_in(app, project),
        Msg::OpenNotes(project) => return settings::projects::notes::open(app, project),
        Msg::AskDeleteProject(project) => return settings::projects::ask_delete(app, project),
    }
    reorder(app);
    Task::none()
}

fn own(msg: Msg) -> Message { Message::Shell(omgui_ui_core::shell::Msg::Sidebar(msg)) }
fn window(msg: Window) -> Message { Message::Shell(omgui_ui_core::shell::Msg::Window(msg)) }

pub fn open_project(project: &str) -> Message { own(Msg::OpenProject(project.to_owned())) }

pub fn view(app: &App) -> Element<'_, Message> {
    height_responsive(move |height| {
        let usage_height = (height >= width(LayoutRole::MinHeight) * 2.0).then_some(height * 0.4);
        contents(app, usage_height)
    })
}

fn contents(app: &App, usage_max_height: Option<f32>) -> Element<'_, Message> {
    let s = &app.shell.sidebar;
    let nodes = settings::peers::nodes(app);
    let projects = settings::projects::names(app);
    let shortcut = app.shell.keymap.chord_for(&CommandId::from_static("session.new")).map(|c| c.label(app.shell.keymap.platform()));
    let new = new_session(shortcut, Some(Message::Run("session.new".into())));
    let icon = text_input::Icon { font: tokens().font(T::Body), code_point: '⌕', size: Some(ts(T::Body).into()), spacing: sp(Sp::S), side: text_input::Side::Left };
    let search = text_input("Search", &s.query).id(SEARCH_ID).on_input(|q| own(Msg::Search(q))).icon(icon).size(ts(T::Body)).font(tokens().font(T::Body)).style(style::input).padding(style::input_padding(row_pad()));
    let top = column![machine_switcher(app, &nodes), new, search, s.rename.as_ref().map(rename_view)].spacing(sp(Sp::Xs));
    let header = row![label("Projects", T::Caption, Tone::Faint).width(Fill), row_action(Icon::Plus, own(Msg::NewProject))].align_y(Alignment::Center);
    let header = container(header).padding(Padding { top: sp(Sp::M), right: sp(Sp::Xs), bottom: 0.0, left: row_pad().left });
    let mut lists = Column::new().push(s.machines_open.then(|| machine_list(app, &nodes))).push(header);
    let active_session = app.sessions().active.as_ref().and_then(|id| app.sessions().summary(id.as_str()));
    let shown = settings::projects::shown(app).map(str::to_owned);
    let highlighted = shown.clone().or_else(|| app.shell.workspace.project.clone()).or_else(|| active_session.and_then(|a| a.project.clone()));
    let query = s.query.to_lowercase();
    let mut visible: Vec<&String> = projects.iter().filter(|p| has_terms(&p.to_lowercase(), &query)).collect();
    visible.sort_by_key(|p| !s.pinned_projects.contains(*p));
    if visible.is_empty() { lists = lists.push(hint(if projects.is_empty() { "No projects yet" } else { "No match" })) }
    for project in visible {
        let on = highlighted.as_deref() == Some(project.as_str());
        let kind = ButtonKind::Row { selected: on };
        let pin = s.pinned_projects.contains(project).then(|| button_icon(Icon::Pin, T::Caption, Tone::Muted, kind));
        let running = app.sessions().rows().any(|each| each.project.as_deref() == Some(project) && row_running(app, each));
        let done = || s.done.iter().any(|id| app.sessions().summary(id).is_some_and(|each| each.project.as_deref() == Some(project)));
        let status = if running { Some(running_indicator()) } else if done() { Some(done_indicator()) } else { None };
        let body = row_button(line(row![button_icon(Icon::Folder, T::Body, Tone::Muted, kind), plain(project.clone(), T::Body).width(Fill), status, pin]), on, open_project(project));
        let actions = [row_action(Icon::Plus, own(Msg::NewChatIn(project.clone()))), row_action(Icon::FileText, own(Msg::OpenNotes(project.clone()))), rename_action("Rename project", RenameTarget::Project(project.clone())), row_action(Icon::Pin, own(Msg::ToggleProjectPin(project.clone()))), row_action(Icon::X, own(Msg::AskDeleteProject(project.clone())))];
        lists = lists.push(hover(body, row_actions(actions, on)));
        if on {
            lists = project_sessions(app, lists, project, &projects, shown.is_some());
        }
    }
    let row = |summary| session_row(app, summary, &projects, shown.is_some());
    if !s.pinned_order.is_empty() { lists = lists.push(header_row("Pinned")).extend(listed(app, &s.pinned_order).map(row)) }
    let delegated = app.sessions().rows().any(|session| s.filter.matches(&session.node) && app.sessions().is_attached_delegation(&session.id));
    lists = lists.push(header_row("Recents")).push((delegated || s.show_delegated).then(|| {
        container(iced::widget::checkbox(s.show_delegated).label("Show delegated sessions").font(tokens().font(T::Body))
            .on_toggle(|show| own(Msg::ShowDelegated(show)))).padding(Padding::from([sp(Sp::Xs), row_pad().left]))
    }));
    if s.recent_order.is_empty() { lists = lists.push(hint(if s.query.is_empty() { "No sessions on this machine" } else { "No match" })) }
    let limit = s.recents_limit();
    lists = lists.extend(listed(app, &s.recent_order).take(limit).map(row));
    let hidden = s.recent_order.len().saturating_sub(limit);
    if hidden > 0 {
        lists = lists.push(row_button(button_label(format!("Show {} more", hidden.min(RECENTS_PAGE)), T::Label, Tone::Muted, ButtonKind::Row { selected: false }), false, own(Msg::ShowMoreRecents)));
    }
    let usage = column![
        rule::horizontal(1).style(style::rule),
        omgui_ui_usage::usage::sidebar(app, window(Window::OpenUsage)),
    ].spacing(sp(Sp::Xs));
    let (lists, usage) = match usage_max_height {
        Some(height) => {
            let rail = scrollable::Scrollbar::new().width(scrollbar_width()).scroller_width(scrollbar_width()).spacing(sp(Sp::Xs));
            let scroll = scrollable(usage).direction(scrollable::Direction::Vertical(rail)).style(style::scrollbar).height(Shrink);
            (lists, Some(container(scroll).max_height(height)))
        }
        None => (lists.push(usage), None),
    };
    let hidden_bar = scrollable::Direction::Vertical(scrollable::Scrollbar::hidden());
    let list = scrollable(lists.spacing(sp(Sp::Xs) / 2.0)).direction(hidden_bar).height(Fill);
    container(column![top, sidebar_list(list), usage, footer(app)].spacing(sp(Sp::Xs)).padding(style::surface_padding(Surface::Side, sp(Sp::S)))).style(style::container(Surface::Side)).width(Fill).height(Fill).into()
}

fn row_running(app: &App, s: &SessionSummary) -> bool { !s.waiting && omgui_ui_session::sessions::busy(app, Some(&omgui_bus::SessionId::from(s.id.as_str()))) }

fn project_sessions<'a>(app: &'a App, mut lists: Column<'a, Message>, project: &str, projects: &[String], on_page: bool) -> Column<'a, Message> {
    let s = &app.shell.sidebar;
    let mut sessions = listed(app, &s.pinned_order).chain(listed(app, &s.recent_order)).filter(|each| each.project.as_deref() == Some(project));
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
    row_button(line(row![status_dot(online), names, chevron]), s.machines_open, own(Msg::ToggleMachines))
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
        let tally = if waiting > 0 { label(format!("{waiting} need you"), T::Caption, Tone::Warn) } else { button_label(format!("{count} sessions"), T::Caption, Tone::Faint, kind) };
        let names = column![plain(name, T::Body), button_label(sub, T::Caption, Tone::Faint, kind)].width(Fill);
        row_button(line(row![status_dot(online), names, tally]), selected, own(Msg::PickMachine(filter)))
    });
    let peers = button(button_label("Manage peers", T::Label, Tone::Normal, ButtonKind::Ghost)).on_press(own(Msg::OpenPeers)).style(style::button(ButtonKind::Ghost)).padding(style::button_padding(ButtonKind::Ghost, row_pad()));
    container(Column::with_children(rows).push(peers).spacing(sp(Sp::Xs) / 2.0)).style(style::container(Surface::Popup)).padding(style::surface_padding(Surface::Popup, sp(Sp::Xs))).into()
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

fn session_row<'a>(app: &'a App, s: &'a SessionSummary, projects: &[String], on_page: bool) -> Element<'a, Message> {
    let sidebar = &app.shell.sidebar;
    let shown = app.sessions().is_active(&s.id) || (omgui_ui_core::shell::screen_is(app, "peers") && app.sessions().get(&s.id).is_some_and(|open| open.remote().is_some()));
    let selected = !on_page && shown;
    let title = container(plain(s.title.as_str(), T::Body).wrapping(text::Wrapping::None)).width(Fill).clip(true);
    let node = (sidebar.filter == NodeFilter::All).then(|| button_label(settings::peers::node(app, &s.node).name, T::Caption, Tone::Faint, ButtonKind::Row { selected }));
    let rename = (!omgui_ui_session::sessions::remote::is_remote(&s.id)).then(|| rename_action("Rename chat", RenameTarget::Session(s.id.clone())));
    let actions = [Some(row_action(Icon::Folder, own(Msg::ToggleMoveMenu(s.id.clone())))), rename, Some(row_action(Icon::Pin, own(Msg::TogglePin(s.id.clone())))), Some(row_action(Icon::X, own(Msg::Delete(s.id.clone()))))];
    let status: Option<Element<'a, Message>> = if s.waiting {
        Some(label("Needs you", T::Caption, Tone::Warn).into())
    } else if row_running(app, s) {
        Some(running_indicator())
    } else if sidebar.done.contains(&s.id) {
        Some(done_indicator())
    } else {
        None
    };
    let session = hover(row_button(line(row![title, status, node]), selected, own(Msg::OpenSession(s.id.clone()))), row_actions(actions.into_iter().flatten(), selected));
    if sidebar.move_menu.as_deref() != Some(s.id.as_str()) {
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
fn header_row(text: &str) -> Element<'_, Message> { container(label(text, T::Caption, Tone::Faint)).padding(Padding::from([sp(Sp::Xs), row_pad().left]).top(sp(Sp::M))).into() }
fn hint(text: &str) -> Element<'_, Message> { container(label(text, T::Label, Tone::Faint)).padding(Padding::from([sp(Sp::Xs), row_pad().left])).into() }
fn running_indicator<'a>() -> Element<'a, Message> { tip(spinner(T::Caption), "Running", tooltip::Position::Bottom) }
fn done_indicator<'a>() -> Element<'a, Message> { tip(painted(Icon::CircleCheck, T::Caption, C::Done), "Done", tooltip::Position::Bottom) }
