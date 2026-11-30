//! The app frame: sidebar, top bar (breadcrumb, session status, panel toggle, full screen) over a
//! center slot, and a resizable right panel with tabs.

use crate::app::Message as App;
use crate::app::windows::WindowMessage as Window;
use crate::area::PanelTab;
use crate::areas::projects;
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::text::{EllipsisMode, ellipsize_text, measure_text_width};
use crate::kit::theme::{SpaceRole as Sp, TextRole as T, Variant, pad_x, resolve, set_active, sp, text_size as ts, tokens};
use crate::kit::widgets::{Tab, icon_button, label, splitter_edge, splitter_width, tab_strip, width_responsive};
use crate::shell::{NodeStatus, SessionSummary, sidebar};
use iced::theme::Mode;
use iced::widget::operation::{self, AbsoluteOffset, RelativeOffset};
use iced::widget::{button, column, container, mouse_area, row, rule, scrollable, sensor, text, tooltip};
use iced::{Alignment, Element, Fill, Length, Size, Subscription, Task, Theme, mouse};
use loa_settings::app::{Appearance, ThemeRef};
use loa_util::error::Error;

const SIDEBAR_WIDTH: f32 = 272.0;
const SIDEBAR_WIDTHS: (f32, f32) = (200.0, 480.0);
const MIN_PANEL_WIDTH: f32 = 240.0;
const DEFAULT_PANEL_WIDTH: f32 = 420.0;
const MIN_CENTER_WIDTH: f32 = 320.0;
const PANEL_TABS_ID: &str = "loa-panel-tabs";
const PROJECT_TABS_ID: &str = "loa-project-tabs";
const PROJECT_TABS_HEIGHT: f32 = 34.0;
/// Height of the top bar, shared with the panel tab bar so their borders line up.
const TOPBAR_HEIGHT: f32 = 52.0;
/// Pixels a mouse wheel line scrolls a tab strip.
const WHEEL_LINE: f32 = 40.0;

/// A pane that can fill the window, or whose edge is dragged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane { Sidebar, Center, Panel }

#[derive(Debug, Clone)]
pub struct State {
    sidebar: sidebar::State,
    /// The saved appearance resolved against the system mode (an unknown mode counts as dark).
    appearance: Appearance,
    system: Mode,
    theme: Theme,
    variant: Variant,
    theme_errors: Vec<Error>,
    status: Option<String>,
    panel_open: bool,
    panel_width: f32,
    tabs: Vec<PanelTab>,
    /// The tab the user picked; may name a tab not added yet, then the first tab shows.
    active: Option<String>,
    frame: Option<Size>,
    project_tabs: bool,
    /// The projects with a tab in the project strip, in order.
    pub(crate) open_projects: Vec<String>,
    sidebar_width: f32,
    dragging: Option<Pane>,
    full: Option<Pane>,
    /// Tabs shown in their own window instead of the panel.
    detached: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Sidebar(sidebar::Message),
    SelectTab(String),
    TabsWheel(&'static str, mouse::ScrollDelta),
    DragStart(Pane),
    /// The cursor moved to this x while an edge is held.
    DragMove(f32),
    DragEnd,
    TogglePanel,
    ToggleFull(Pane),
    FrameSized(Size),
    /// The user picked a theme; the app saves it.
    SetTheme(ThemeRef),
    SystemTheme(Mode),
    /// Drops this project's tab; its sessions stay open.
    CloseProjectTab(String),
}

impl State {
    /// The frame with the panel open; the task asks the system for its theme.
    pub fn new(appearance: Appearance) -> (Self, Task<Message>) {
        let mut state = Self {
            sidebar: sidebar::State::default(), appearance, system: Mode::None, theme: Theme::Dark, variant: Variant::Dark, theme_errors: Vec::new(),
            status: None, panel_open: true, panel_width: DEFAULT_PANEL_WIDTH, tabs: Vec::new(), active: None,
            frame: None, project_tabs: false, open_projects: Vec::new(), sidebar_width: SIDEBAR_WIDTH, dragging: None, full: None, detached: Vec::new(),
        };
        state.refresh_theme();
        (state, iced::system::theme().map(Message::SystemTheme))
    }
    pub fn subscription(&self) -> Subscription<Message> { iced::system::theme_changes().map(Message::SystemTheme) }
    pub fn theme(&self) -> Theme { self.theme.clone() }
    pub fn appearance(&self) -> &Appearance { &self.appearance }
    /// What failed resolving the appearance: an unknown theme, bad overrides.
    pub fn theme_errors(&self) -> &[Error] { &self.theme_errors }
    /// Resolves the tokens and makes them active.
    fn refresh_theme(&mut self) {
        let preferred = if self.system == Mode::Light { Variant::Light } else { Variant::Dark };
        let (set, errors) = resolve(&self.appearance, preferred);
        (self.theme, self.variant, self.theme_errors) = (set.theme(), set.variant, errors);
        set_active(set);
    }
    pub fn sidebar(&self) -> &sidebar::State { &self.sidebar }
    pub fn sidebar_mut(&mut self) -> &mut sidebar::State { &mut self.sidebar }
    /// Highlights the selected project in the sidebar and the project tab strip.
    pub fn set_active_project(&mut self, project: Option<String>) { self.sidebar.active_project = project }
    pub fn set_shown_project(&mut self, project: Option<String>) { self.sidebar.shown_project = project }
    pub fn set_project_tabs(&mut self, enabled: bool) { self.project_tabs = enabled }
    pub fn project_tabs(&self) -> bool { self.project_tabs }
    pub fn full(&self) -> Option<Pane> { self.full }
    pub fn set_detached(&mut self, tabs: Vec<String>) { self.detached = tabs }
    fn is_detached(&self, tab: &str) -> bool { self.detached.iter().any(|d| d == tab) }
    /// The short status of the shown session in the top bar, e.g. "Running".
    pub fn set_session_status(&mut self, status: Option<String>) { self.status = status }
    /// Replaces the panel tabs; the active tab stays when it is still there.
    pub fn set_tabs(&mut self, tabs: Vec<PanelTab>) { self.tabs = tabs }
    pub fn tabs(&self) -> &[PanelTab] { &self.tabs }
    pub fn panel_open(&self) -> bool { self.panel_open }
    /// The active session and its node, as the top bar shows them.
    fn breadcrumb(&self) -> Option<(&SessionSummary, NodeStatus)> {
        let s = self.sidebar.active().and_then(|id| self.sidebar.session(id))?;
        let nodes = self.sidebar.nodes();
        Some((s, nodes.get(&s.node).cloned().unwrap_or_else(|| NodeStatus { key: s.node.clone(), name: nodes.name_of(&s.node).to_owned(), online: false, local: false })))
    }
    /// Adds a tab, or replaces the tab with the same id.
    pub fn add_tab(&mut self, tab: PanelTab) {
        match self.tabs.iter_mut().find(|t| t.id == tab.id) {
            Some(t) => *t = tab,
            None => self.tabs.push(tab),
        }
    }
    /// Opens the panel on this tab; pair it with [`State::reveal_active_tab`].
    pub fn show_tab(&mut self, id: &str) {
        if self.tabs.iter().any(|t| t.id == id) {
            self.active = Some(id.to_owned());
            self.set_panel_open(true);
        }
    }
    /// Snaps an overflowing tab bar to the active tab's share of it, so the first and last tabs land at its ends.
    pub fn reveal_active_tab<M: Send + 'static>(&self) -> Task<M> {
        let index = self.active_tab().and_then(|a| self.tabs.iter().position(|t| t.id == a)).unwrap_or(0);
        let x = if self.tabs.len() < 2 { 0.0 } else { index as f32 / (self.tabs.len() - 1) as f32 };
        operation::snap_to(PANEL_TABS_ID, RelativeOffset { x: Some(x), y: None })
    }
    fn active_tab(&self) -> Option<&str> {
        self.active.as_deref().filter(|a| self.tabs.iter().any(|t| t.id == *a)).or_else(|| self.tabs.first().map(|t| t.id.as_str()))
    }
    /// Opens or closes the panel, keeping width and tab; closing leaves its full screen.
    pub fn set_panel_open(&mut self, open: bool) {
        self.panel_open = open;
        if self.dragging == Some(Pane::Panel) { self.dragging = None }
        if !open && self.full == Some(Pane::Panel) { self.full = None }
    }
    fn max_panel_width(&self) -> f32 {
        self.frame.map_or(f32::INFINITY, |f| (f.width - self.sidebar_width - MIN_CENTER_WIDTH - 2.0 * splitter_width()).max(MIN_PANEL_WIDTH))
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Sidebar(m) => self.sidebar.update(m),
            Message::TabsWheel(id, delta) => return wheel_tabs(id, delta),
            Message::SetTheme(theme) => {
                self.appearance.theme = theme;
                self.refresh_theme();
            }
            Message::SystemTheme(mode) => {
                self.system = mode;
                self.refresh_theme();
            }
            Message::SelectTab(id) => if self.tabs.iter().any(|t| t.id == id) { self.active = Some(id) },
            Message::DragStart(pane) => self.dragging = (pane != Pane::Panel || self.panel_open).then_some(pane),
            Message::DragMove(x) => match (self.dragging, self.frame) {
                (Some(Pane::Panel), Some(f)) => self.panel_width = (f.width - x - splitter_width() / 2.0).min(self.max_panel_width()).max(MIN_PANEL_WIDTH),
                (Some(Pane::Sidebar), _) => self.sidebar_width = (x - splitter_width() / 2.0).clamp(SIDEBAR_WIDTHS.0, SIDEBAR_WIDTHS.1),
                _ => {}
            },
            Message::DragEnd => self.dragging = None,
            Message::TogglePanel => self.set_panel_open(!self.panel_open),
            Message::ToggleFull(pane) => self.full = (self.full != Some(pane)).then_some(pane),
            Message::FrameSized(size) => self.frame = Some(size),
            Message::CloseProjectTab(project) => self.open_projects.retain(|open| *open != project),
        }
        Task::none()
    }

    /// The frame around `center`; `panel_body` draws the active tab's body.
    pub fn view<'a>(&'a self, center: Element<'a, App>, panel_body: impl FnOnce(&'a str) -> Element<'a, App>) -> Element<'a, App> {
        let full = self.full;
        let show = |pane| full.is_none() || full == Some(pane);
        let edge = |pane| full.is_none().then(|| splitter_edge(App::Shell(Message::DragStart(pane))));
        let mut frame = row![];
        if show(Pane::Sidebar) {
            let width = if full == Some(Pane::Sidebar) { Length::Fill } else { Length::Fixed(self.sidebar_width) };
            frame = frame.push(container(self.sidebar.view()).width(width).height(Fill));
        }
        frame = frame.push(edge(Pane::Sidebar));
        if show(Pane::Center) {
            let strip = self.project_tabs.then(|| column![self.project_tabs_view(), rule::horizontal(1).style(style::rule)]);
            let center = container(center).style(style::container(Surface::Ground)).width(Fill).height(Fill);
            frame = frame.push(column![strip, self.topbar(), center].width(Fill));
        }
        if self.panel_open && show(Pane::Panel) {
            frame = frame.push(edge(Pane::Panel)).push(self.panel_view(panel_body));
        }
        let mut tracked = mouse_area(frame);
        if self.dragging.is_some() {
            let end = App::Shell(Message::DragEnd);
            tracked = tracked.on_move(|p| App::Shell(Message::DragMove(p.x))).on_release(end.clone()).on_exit(end).interaction(mouse::Interaction::ResizingHorizontally);
        }
        sensor(tracked).on_show(|s| App::Shell(Message::FrameSized(s))).on_resize(|s| App::Shell(Message::FrameSized(s))).into()
    }

    /// The strip of open projects above the top bar; closing a tab only drops the tab.
    fn project_tabs_view(&self) -> Element<'_, App> {
        let active = self.sidebar.active_project.as_deref();
        let tabs = tab_strip(self.open_projects.iter().map(|p| {
            let close = button(tinted(Icon::X, T::Caption, Tone::Muted)).on_press(App::Shell(Message::CloseProjectTab(p.clone()))).style(style::button(ButtonKind::Ghost)).padding(sp(Sp::Xs) / 2.0);
            Tab { label: p.as_str(), icon: None, active: active == Some(p.as_str()), on: open_project(p), id: None, trailing: Some(close.into()) }
        }));
        container(scrolling_strip(PROJECT_TABS_ID, tabs)).style(style::container(Surface::Side)).padding(pad_x(Sp::S)).center_y(PROJECT_TABS_HEIGHT).width(Fill).into()
    }

    fn panel_view<'a>(&'a self, panel_body: impl FnOnce(&'a str) -> Element<'a, App>) -> Element<'a, App> {
        let active = self.active_tab();
        let tabs = tab_strip(self.tabs.iter().map(|t| {
            let trailing = self.is_detached(&t.id).then(|| tinted(Icon::ExternalLink, T::Caption, Tone::Muted).into());
            Tab { label: t.title.as_str(), icon: t.icon, active: active == Some(t.id.as_str()), on: App::Shell(Message::SelectTab(t.id.clone())), id: None, trailing }
        }));
        let is_full = self.full == Some(Pane::Panel);
        let full = icon_button(if is_full { Icon::Minimize } else { Icon::Maximize }, if is_full { "Restore panel" } else { "Fill window" }, Some(App::Shell(Message::ToggleFull(Pane::Panel))));
        let detach = active.filter(|id| !self.is_detached(id)).map(|id| icon_button(Icon::ExternalLink, "Open in a window", Some(App::Window(Window::Detach(id.to_owned())))));
        let controls = row![scrolling_strip(PANEL_TABS_ID, tabs), detach, full].spacing(sp(Sp::Xs)).align_y(Alignment::Center);
        let tab_bar = container(controls).style(style::container(Surface::Side)).padding(pad_x(Sp::S)).center_y(TOPBAR_HEIGHT).width(Fill);
        let body: Element<'a, App> = match active {
            Some(id) if self.is_detached(id) => {
                let title = self.tabs.iter().find(|t| t.id == id).map_or(id, |t| t.title.as_str());
                let action = |s, kind, on| button(label(s, T::Label, Tone::Normal)).on_press(App::Window(on)).style(style::button(kind)).padding([sp(Sp::Xs) * 1.5, sp(Sp::M)]);
                let actions = row![action("Show window", ButtonKind::Secondary, Window::Show(id.to_owned())), action("Reattach here", ButtonKind::Primary, Window::ReattachTab(id.to_owned()))];
                let note = column![tinted(Icon::ExternalLink, T::Title, Tone::Muted), label(format!("{title} is in its own window"), T::Body, Tone::Normal), actions.spacing(sp(Sp::S))];
                container(note.spacing(sp(Sp::M)).align_x(Alignment::Center)).center(Fill).into()
            }
            Some(id) => panel_body(id),
            None => container(label("Nothing to show", T::Body, Tone::Muted)).center_x(Fill).padding(sp(Sp::Xl)).into(),
        };
        let width = if is_full { Length::Fill } else { Length::Fixed(self.panel_width.min(self.max_panel_width())) };
        container(column![tab_bar, rule::horizontal(1).style(style::rule), container(body).width(Fill).height(Fill)]).style(style::container(Surface::Side)).width(width).height(Fill).into()
    }

    fn topbar(&self) -> Element<'_, App> {
        let status = self.status.as_deref().map(|s| container(label(s, T::Caption, Tone::Faint).wrapping(text::Wrapping::None)).padding(pad_x(Sp::Xs)));
        let toggle = icon_button(Icon::PanelRight, if self.panel_open { "Hide panel" } else { "Show panel" }, Some(App::Shell(Message::TogglePanel)));
        let (icon, tip) = if self.full == Some(Pane::Center) { (Icon::Minimize, "Exit full screen") } else { (Icon::Maximize, "Full screen chat") };
        // The breadcrumb takes what the controls leave and shortens to fit it.
        let crumbs = width_responsive(move |width| self.breadcrumb_view(width));
        let bar = row![crumbs].push(status).push(toggle).push(icon_button(icon, tip, Some(App::Shell(Message::ToggleFull(Pane::Center))))).spacing(sp(Sp::S)).align_y(Alignment::Center);
        container(bar.padding(pad_x(Sp::M))).style(style::container(Surface::Ground)).width(Fill).center_y(TOPBAR_HEIGHT).clip(true).into()
    }

    /// The breadcrumb, its project and title ellipsized to fit `budget`; a shortened piece shows its full text on hover.
    fn breadcrumb_view(&self, budget: f32) -> Element<'_, App> {
        let (body_size, label_size, gap) = (ts(T::Body), ts(T::Label), sp(Sp::S));
        let body_font = tokens().font(T::Body);
        let bold_font = iced::Font { weight: iced::font::Weight::Bold, ..body_font };
        let chevron = || tinted(Icon::ChevronRight, T::Label, Tone::Muted);
        let strong = |s: String| label(s, T::Body, Tone::Normal).font(bold_font).wrapping(text::Wrapping::None);
        let fit = |s: &str, width: f32, font| ellipsize_text(s, width, body_size, font, EllipsisMode::End);
        let mut left = row![].spacing(gap).align_y(Alignment::Center);
        match (&self.sidebar.shown_project, self.breadcrumb()) {
            (Some(project), _) => {
                let shown = fit(project, (budget - measure_text_width("Projects", body_size, body_font) - 2.0 * gap - label_size).max(0.0), bold_font);
                let title = tip_if_cut(strong(shown.clone()).into(), &shown, project);
                left = left.push(label("Projects", T::Body, Tone::Muted).wrapping(text::Wrapping::None)).push(chevron()).push(title);
            }
            (None, None) => {
                let shown = fit("New session", budget, body_font);
                left = left.push(tip_if_cut(label(shown.clone(), T::Body, Tone::Muted).wrapping(text::Wrapping::None).into(), &shown, "New session"));
            }
            (None, Some((session, node))) => {
                let place = match &session.project {
                    Some(project) => Some((Some(project.as_str()), if node.local { project.clone() } else { format!("{project} on {}", node.name) })),
                    None => (!node.local).then(|| (None, format!("on {}", node.name))),
                };
                let overhead = match &place {
                    Some((Some(_), _)) => 2.0 * sp(Sp::Xs) + 2.0 * gap + label_size,
                    Some((None, _)) => 2.0 * gap + label_size,
                    None => 0.0,
                };
                let waiting = if session.waiting { gap + measure_text_width("· Needs you", label_size, tokens().font(T::Label)) } else { 0.0 };
                let content = (budget - overhead - waiting).max(0.0);
                let title_budget = match place {
                    Some((project, full_place)) => {
                        let reserve = measure_text_width(&session.title, body_size, bold_font).min(content * 0.55);
                        let shown = fit(&full_place, (content - reserve).min(measure_text_width(&full_place, body_size, body_font)).max(0.0), body_font);
                        let crumb = label(shown.clone(), T::Body, Tone::Muted).wrapping(text::Wrapping::None);
                        let crumb: Element<'_, App> = match project {
                            Some(project) => button(crumb).on_press(open_project(project)).style(style::button(ButtonKind::Ghost)).padding([sp(Sp::Xs) / 2.0, sp(Sp::Xs)]).into(),
                            None => crumb.into(),
                        };
                        left = left.push(tip_if_cut(crumb, &shown, &full_place)).push(chevron());
                        (content - measure_text_width(&shown, body_size, body_font)).max(0.0)
                    }
                    None => content,
                };
                let shown = fit(&session.title, title_budget, bold_font);
                let title = tip_if_cut(strong(shown.clone()).into(), &shown, &session.title);
                left = left.push(title).push(session.waiting.then(|| label("· Needs you", T::Label, Tone::Warn).wrapping(text::Wrapping::None)));
            }
        }
        container(left).width(Fill).clip(true).into()
    }
}

/// Opens `project`'s page.
pub(crate) fn open_project(project: &str) -> App { App::area(projects::Message::Open(project.to_owned())) }

/// `el`, with `full` on hover when it was shortened to `shown`.
fn tip_if_cut<'a>(el: Element<'a, App>, shown: &str, full: &str) -> Element<'a, App> {
    if shown == full {
        return el;
    }
    let tip = container(label(full.to_owned(), T::Caption, Tone::Normal)).padding([sp(Sp::Xs), sp(Sp::S)]).style(style::container(Surface::Tooltip));
    tooltip(el, tip, tooltip::Position::Bottom).into()
}

/// A tab strip that scrolls sideways under the wheel, with a thin scrollbar below the tabs so it never covers one.
fn scrolling_strip<'a>(id: &'static str, tabs: impl Into<Element<'a, App>>) -> Element<'a, App> {
    let w = sp(Sp::Xs) / 2.0;
    let direction = scrollable::Direction::Horizontal(scrollable::Scrollbar::new().width(w).scroller_width(w).spacing(iced::Pixels::ZERO));
    mouse_area(scrollable(tabs).id(id).direction(direction).style(style::scrollbar(true)).width(Fill)).on_scroll(move |d| App::Shell(Message::TabsWheel(id, d))).into()
}

fn wheel_tabs(id: &'static str, delta: mouse::ScrollDelta) -> Task<Message> {
    let x = match delta {
        mouse::ScrollDelta::Lines { y, .. } => -y * WHEEL_LINE,
        mouse::ScrollDelta::Pixels { y, .. } => -y,
    };
    if x == 0.0 { Task::none() } else { operation::scroll_by(id, AbsoluteOffset { x, y: 0.0 }) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panes_resize_within_bounds_go_full_and_follow_the_theme() {
        let (mut state, _) = State::new(Appearance::default());
        let send = |state: &mut State, messages: &[Message]| messages.iter().for_each(|m| drop(state.update(m.clone())));
        state.set_tabs(["diff", "files"].map(|t| PanelTab::new(t, t, true)).to_vec());
        send(&mut state, &[Message::FrameSized(Size::new(1600.0, 900.0)), Message::SelectTab("files".into()), Message::SelectTab("gone".into())]);
        let max_panel = 1600.0 - SIDEBAR_WIDTH - MIN_CENTER_WIDTH - 2.0 * splitter_width();
        for (pane, x, width) in [(Pane::Panel, 1100.0, 497.0), (Pane::Panel, 10.0, max_panel), (Pane::Panel, 1590.0, MIN_PANEL_WIDTH), (Pane::Sidebar, 343.0, 340.0), (Pane::Sidebar, 5000.0, 480.0)] {
            send(&mut state, &[Message::DragStart(pane), Message::DragMove(x), Message::DragEnd, Message::DragMove(600.0)]);
            assert_eq!(if pane == Pane::Panel { state.panel_width } else { state.sidebar_width }, width, "{pane:?} to {x}");
        }
        send(&mut state, &[Message::TogglePanel, Message::TogglePanel, Message::ToggleFull(Pane::Panel), Message::ToggleFull(Pane::Center)]);
        assert_eq!((state.active_tab(), state.full()), (Some("files"), Some(Pane::Center)), "the panel keeps its tab and the chat takes over");
        send(&mut state, &[Message::ToggleFull(Pane::Panel), Message::TogglePanel]);
        assert_eq!(state.full(), None, "closing the panel leaves its full screen");
        send(&mut state, &[Message::SystemTheme(Mode::Light), Message::SetTheme(ThemeRef("nope".into()))]);
        assert_eq!((state.variant, state.theme_errors().len()), (Variant::Light, 1), "unknown themes fall back to the system");
    }

    #[test]
    fn breadcrumb_follows_the_active_session_and_the_frame_renders_narrow() {
        let (mut state, _) = State::new(Appearance::default());
        state.sidebar.set_nodes(vec![NodeStatus { key: "k-box".into(), name: "buildbox".into(), online: true, local: false }]);
        state.sidebar.upsert_session(SessionSummary { id: "s1".into(), title: "Ship it".into(), project: Some("loa".into()), node: "k-box".into(), pinned: false, waiting: true, updated: 1 });
        let _ = state.update(Message::Sidebar(sidebar::Message::OpenSession("s1".into())));
        let (crumb, node) = state.breadcrumb().unwrap();
        assert_eq!((crumb.title.as_str(), node.name.as_str(), crumb.waiting), ("Ship it", "buildbox", true));
        let view = state.view(iced::widget::space().into(), |_| iced::widget::space().into());
        assert!(iced_test::Simulator::with_size(iced::Settings::default(), Size::new(700.0, 500.0), view).find("Ship it").is_ok());
    }
}
