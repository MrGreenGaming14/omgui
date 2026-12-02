//! Tile catalog, grid rendering and pane interactions.
//!
//! The layout state lives in `state`; single-tab dragging lives in `drag`.
//! This module owns the tile catalog and renders the `pane_grid`
//! every region of the shell is partitioned into.

pub(crate) mod drag;
mod state;

pub use state::{Stack, Tiles};

use std::borrow::Cow;

use iced::advanced::layout::{self, Layout as WidgetLayout};
use iced::advanced::renderer::{self, Renderer as _};
use iced::advanced::widget::{Tree, Widget};
use iced::widget::operation::{self, AbsoluteOffset};
use iced::widget::pane_grid::{self, Pane};
use iced::widget::{column, container, mouse_area, row, scrollable, space};
use iced::{Alignment, Element, Fill, Length, Rectangle, Renderer, Size, Task, Theme, mouse};
use omgui_settings::app::Layout;

use crate::app::{App, Message};
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, sp, width};
use crate::kit::widgets::{Tab, icon_button, label, menu_row, tab_scroll, text_button, width_responsive};
use crate::shell::{button_bars, sidebar, windows};
use crate::{chat, panels, sandbox, settings, surfaces, terminal, tools, usage};

const MIN_RATIO: f32 = 0.05;
const MAX_RATIO: f32 = 0.95;
const WHEEL_LINE: f32 = 40.0;

type KindView = for<'a> fn(&'a App) -> Element<'a, Message>;

fn composer_view(app: &App) -> Element<'_, Message> { chat::view_composer(app, app.sessions.active.as_ref()) }

/// The tile catalog: `(id, title, icon, view)`. Unknown ids are kept and
/// drawn as a placeholder with a remove button for forward compatibility.
const KINDS: &[(&str, &str, Option<Icon>, KindView)] = &[
    ("sidebar", "Sidebar", Some(Icon::PanelRight), sidebar::view),
    ("chat", "Chat", Some(Icon::Sparkles), super::chat_tile),
    ("composer", "Composer", Some(Icon::Brain), composer_view),
    ("diff", "Diff", Some(Icon::GitCompare), |app| panels::diff::view_tab(app, "diff").unwrap()),
    ("files", "Files", Some(Icon::Folder), |app| panels::files::view_tab(app, "files").unwrap()),
    ("terminal", "Terminal", Some(Icon::Terminal), |app| terminal::view_tab(app, "terminal").unwrap()),
    ("harnesses", "Harnesses", None, |app| settings::harness::view_tab(app, "harnesses").unwrap()),
    ("agents", "Agents", Some(Icon::Bot), |app| panels::agents::view_tab(app, "agents").unwrap()),
    ("jobs", "Background Jobs", Some(Icon::Terminal), |app| panels::agents::view_tab(app, "jobs").unwrap()),
    ("session", "Session tree", Some(Icon::GitFork), |app| panels::tree::view_tab(app, "session").unwrap()),
    ("tools", "Tools", Some(Icon::Wrench), |app| tools::view_tab(app, "tools").unwrap()),
    ("remote-shell", "Remote shell", Some(Icon::Terminal), |app| terminal::view_tab(app, "remote-shell").unwrap()),
    ("surfaces", "Surfaces", Some(Icon::Globe), |app| surfaces::view_tab(app, "surfaces").unwrap()),
    ("peers", "Peers", None, |app| settings::peers::view_tab(app, "peers").unwrap()),
    ("sandbox", "Sandbox", None, |app| sandbox::view_tab(app, "sandbox").unwrap()),
    ("profiles", "Profiles", Some(Icon::Settings), settings::profiles::view),
    ("buttons", "Buttons", Some(Icon::Play), settings::buttons::view),
    ("screen.sessions", "Sessions", Some(Icon::GitFork), crate::sessions::transfer::view_screen),
    ("screen.decisions", "Decisions", Some(Icon::Shield), crate::decisions::view_screen),
    ("screen.models", "Models", Some(Icon::Cpu), settings::models::view_screen),
    ("screen.agents", "Agents", Some(Icon::Bot), settings::agents::view_screen),
    ("screen.workflows", "Workflows", Some(Icon::SlidersHorizontal), settings::workflows::view_screen),
    ("screen.projects", "Projects", Some(Icon::Folder), settings::projects::view_screen),
    ("screen.peers", "Peers", Some(Icon::Globe), settings::peers::view_screen),
    ("screen.updates", "Updates", Some(Icon::Gauge), settings::updates::view_screen),
    ("usage", "Usage", Some(Icon::Gauge), usage::view),
    ("appearance", "Appearance", Some(Icon::SlidersHorizontal), settings::appearance::view),
];

#[derive(Debug, Clone)]
pub enum Msg {
    Drag(drag::Msg),
    Focus(Pane),
    Select(Pane, usize),
    Close(Pane, usize),
    Menu(Pane, Option<pane_grid::Axis>),
    DismissMenu(Pane),
    AddKind(Pane, String),
    Maximize(Pane),
    Reset,
    ToggleDock,
    Resize(pane_grid::Split, f32),
    StripWheel(Pane, mouse::ScrollDelta),
}

fn msg(m: Msg) -> Message { Message::Shell(crate::shell::Msg::Tiles(m)) }
fn windows_msg(m: windows::Msg) -> Message { Message::Shell(crate::shell::Msg::Window(m)) }

pub(crate) fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Drag(msg) => return drag::update(app, msg),
        other => {
            let tiles = &mut app.shell.tiles;
            match other {
                Msg::Focus(pane) => {
                    if tiles.menu.is_some_and(|(target, _)| target != pane) { tiles.menu = None; }
                    tiles.focus_pane(pane);
                }
                Msg::Select(pane, index) => tiles.select(pane, index),
                Msg::Close(pane, index) => { tiles.close(pane, index); }
                Msg::Menu(pane, axis) => tiles.menu = if tiles.menu == Some((pane, axis)) { None } else { Some((pane, axis)) },
                Msg::DismissMenu(pane) => {
                    if tiles.menu.is_some_and(|(target, _)| target == pane) { tiles.menu = None; }
                }
                Msg::AddKind(pane, id) => {
                    let Some((_, axis)) = tiles.menu.take().filter(|(target, _)| *target == pane) else { return Task::none() };
                    if title(app, &id).is_none() || !available(app, &id) { return Task::none() }
                    app.shell.tiles.add(pane, &id, axis);
                    if matches!(app.shell.screen, Some(s) if Some(s) == id.strip_prefix("screen.")) {
                        app.shell.screen = None;
                    }
                }
                Msg::Maximize(pane) => tiles.toggle_maximize(pane),
                Msg::Reset => {
                    let windows = std::mem::take(&mut tiles.windows);
                    let revision = tiles.revision.wrapping_add(1);
                    *tiles = Tiles::from_layout(&Layout::default());
                    tiles.revision = revision;
                    for win in &windows {
                        if !tiles.contains(&win.tab) {
                            tiles.open(&win.tab, false);
                        }
                    }
                    tiles.windows = windows;
                }
                Msg::ToggleDock => tiles.toggle_dock(),
                Msg::Resize(split, ratio) => {
                    tiles.grid.resize(split, ratio.clamp(MIN_RATIO, MAX_RATIO));
                    tiles.touch();
                }
                Msg::StripWheel(pane, delta) => {
                    let x = match delta {
                        mouse::ScrollDelta::Lines { y, .. } => -y * WHEEL_LINE,
                        mouse::ScrollDelta::Pixels { y, .. } => -y,
                    };
                    return if x == 0.0 { Task::none() } else { operation::scroll_by(strip_id(pane), AbsoluteOffset { x, y: 0.0 }) };
                }
                Msg::Drag(_) => unreachable!(),
            }
        }
    }
    Task::none()
}

fn strip_id(pane: Pane) -> String { format!("omgui-tiles-strip-{pane:?}") }

pub(crate) fn kinds(app: &App) -> impl Iterator<Item = (Cow<'_, str>, &str, Option<Icon>)> + '_ {
    KINDS.iter().map(|&(id, title, icon, _)| (Cow::Borrowed(id), title, icon)).chain(
        button_bars::tile_bars(app).map(|bar| (Cow::Owned(format!("{}{}", button_bars::TILE_PREFIX, bar.id)), bar.id.as_str(), Some(Icon::Play))),
    )
}

/// The title of a kind, if it is catalogued.
pub(crate) fn title<'a>(app: &'a App, id: &str) -> Option<&'a str> {
    KINDS.iter().find(|(kind, ..)| *kind == id).map(|(_, title, ..)| *title)
        .or_else(|| button_bars::tile_bar(app, id).map(|bar| bar.id.as_str()))
}

fn kind_icon(app: &App, id: &str) -> Option<Icon> {
    KINDS.iter().find(|(kind, ..)| *kind == id).map_or_else(
        || button_bars::tile_bar(app, id).map(|_| Icon::Play),
        |(_, _, icon, _)| *icon,
    )
}

/// Renders a tile by catalog id; unknown ids draw a removable placeholder.
pub(crate) fn view_kind<'a>(app: &'a App, id: &str) -> Element<'a, Message> {
    if let Some(bar) = button_bars::tile_bar(app, id) { return button_bars::tile(app, bar) }
    KINDS.iter().find(|(kind, ..)| *kind == id).map_or_else(
        || unknown_kind(id, app.shell.tiles.find(id).filter(|(pane, _)| app.shell.tiles.can_close(*pane)).map(|(pane, index)| msg(Msg::Close(pane, index)))),
        |(_, _, _, view)| view(app),
    )
}

pub(crate) fn unknown_kind<'a>(id: &str, on_remove: Option<Message>) -> Element<'a, Message> {
    let remove = text_button("Remove", ButtonKind::Secondary, on_remove);
    container(column![label(format!("Unknown tile `{id}`"), T::Body, Tone::Muted), remove].spacing(sp(Sp::S)).align_x(Alignment::Center)).center(Fill).into()
}

pub(crate) fn view<'a>(app: &'a App) -> Element<'a, Message> {
    let tiles = &app.shell.tiles;
    let grid = pane_grid::PaneGrid::new(&tiles.grid, |pane: Pane, stack: &Stack, _maximized: bool| {
        pane_grid::Content::new(stack_body(app, pane, stack))
            .title_bar(title_bar(app, pane, stack))
            .style(style::container(Surface::Ground))
    })
    .on_click(|pane| msg(Msg::Focus(pane)))
    .on_drag(|event| msg(Msg::Drag(drag::Msg::Grid(event))))
    .on_resize(sp(Sp::S), |event| msg(Msg::Resize(event.split, event.ratio)))
    .spacing(sp(Sp::Xs));
    drag::root(app, grid)
}

fn stack_body<'a>(app: &'a App, pane: Pane, stack: &'a Stack) -> Element<'a, Message> {
    let body = match stack.tabs.get(stack.active) {
        Some(id) if app.shell.windows.is_detached(id) => {
            let actions = row![
                text_button("Show window", ButtonKind::Secondary, Some(windows_msg(windows::Msg::Show(id.clone())))),
                text_button("Reattach here", ButtonKind::Primary, Some(windows_msg(windows::Msg::ReattachTab(id.clone())))),
            ].spacing(sp(Sp::S));
            let note = column![tinted(Icon::ExternalLink, T::Title, Tone::Muted), label(format!("{} is in its own window", title(app, id).unwrap_or(id)), T::Body, Tone::Normal), actions];
            container(note.spacing(sp(Sp::M)).align_x(Alignment::Center)).center(Fill).into()
        }
        Some(id) => view_kind(app, id),
        None => space().into(),
    };
    drag::body(app, pane, container(body).width(Fill).height(Fill).clip(true).into())
}

fn title_bar<'a>(app: &'a App, pane: Pane, stack: &'a Stack) -> pane_grid::TitleBar<'a, Message> {
    let tiles = &app.shell.tiles;
    let maximized = tiles.grid.maximized() == Some(pane);
    let can_close = tiles.can_close(pane);
    let grip_width = sp(Sp::Xl);
    let controls = width_responsive(move |available| {
        let tabs = stack.tabs.iter().enumerate().map(|(index, id)| Tab {
            label: title(app, id).unwrap_or(id),
            icon: kind_icon(app, id),
            active: index == stack.active,
            on: msg(Msg::Select(pane, index)),
            id: None,
            trailing: Some(icon_button(Icon::X, "Close tile", can_close.then(|| msg(Msg::Close(pane, index))))),
        });
        let strip = drag::tab_strip(app, pane, tabs);
        let strip = mouse_area(tab_scroll(strip).id(strip_id(pane)))
            .on_scroll(move |delta| msg(Msg::StripWheel(pane, delta)));
        let plus = icon_button(Icon::Plus, "Add tile", Some(msg(Msg::Menu(pane, None))));
        let menu = app.shell.tiles.menu.filter(|(target, _)| *target == pane).map(|_| menu_view(app, pane));
        let plus = crate::kit::widgets::popover(plus, menu).own_width().on_dismiss(msg(Msg::DismissMenu(pane)));
        let full = icon_button(if maximized { Icon::Minimize } else { Icon::Maximize }, if maximized { "Restore pane" } else { "Maximize pane" }, Some(msg(Msg::Maximize(pane))));
        let detach = stack.tabs.get(stack.active).filter(|id| !app.shell.windows.is_detached(id))
            .map(|id| icon_button(Icon::ExternalLink, "Open in a window", Some(windows_msg(windows::Msg::Detach(id.clone())))));
        container(row![strip, plus, detach, full].spacing(sp(Sp::Xs)).align_y(Alignment::Center))
            .width((available - grip_width).max(0.0)).center_y(width(LayoutRole::BarHeight)).into()
    });
    pane_grid::TitleBar::new(Element::new(Grip(grip_width)))
        .controls(controls)
        .always_show_controls()
        .style(style::container(Surface::Side))
}

// Iced excludes both title-content and controls bounds from pane dragging.
// Paint the grip in the gap left by the right-aligned controls, without
// claiming that gap as part of the title-content layout.
struct Grip(f32);

impl Widget<Message, Theme, Renderer> for Grip {
    fn size(&self) -> Size<Length> { Size::new(0.0.into(), width(LayoutRole::BarHeight).into()) }

    fn layout(&mut self, _: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(Size::new(0.0, width(LayoutRole::BarHeight).min(limits.max().height)))
    }

    fn draw(&self, _: &Tree, renderer: &mut Renderer, theme: &Theme, _: &renderer::Style, layout: WidgetLayout<'_>, _: mouse::Cursor, _: &Rectangle) {
        let bounds = layout.bounds();
        let dot = sp(Sp::Xs) / 2.0;
        let color = Tone::Muted.color(theme);
        for y in [-1.0, 0.0, 1.0] {
            for x in [-0.5, 0.5] {
                renderer.fill_quad(renderer::Quad {
                    bounds: Rectangle { x: bounds.x + self.0 / 2.0 + (2.0 * x - 0.5) * dot, y: bounds.center_y() + (2.0 * y - 0.5) * dot, width: dot, height: dot },
                    border: iced::border::rounded(dot),
                    ..renderer::Quad::default()
                }, color);
            }
        }
    }
}

fn available(app: &App, id: &str) -> bool {
    !app.shell.tiles.contains(id) && !app.shell.windows.is_detached(id)
}

fn menu_view<'a>(app: &'a App, pane: Pane) -> Element<'a, Message> {
    let tiles = &app.shell.tiles;
    let axis = tiles.menu.as_ref().and_then(|(p, axis)| (*p == pane).then_some(*axis)).flatten();
    let heading = label(match axis {
        Some(pane_grid::Axis::Vertical) => "Split right",
        Some(pane_grid::Axis::Horizontal) => "Split down",
        None => "Add tile",
    }, T::Caption, Tone::Muted);
    let mut rows = kinds(app).filter(|(id, ..)| available(app, id)).map(|(id, title, icon)| {
        menu_row(icon, title, false, msg(Msg::AddKind(pane, id.into_owned())))
    }).peekable();
    let mut list = column![heading].spacing(sp(Sp::Xs));
    if rows.peek().is_none() {
        list = list.push(label("No more tiles", T::Caption, Tone::Faint));
    } else {
        for row in rows { list = list.push(row); }
    }
    container(scrollable(list).height(Length::Shrink).width(Fill)).style(style::container(Surface::Popup))
        .width(width(LayoutRole::NavWidth)).max_height(width(LayoutRole::BarHeight) * 7.0).padding(sp(Sp::S)).into()
}

pub(super) fn cancel_drag(app: &mut App) -> bool {
    drag::cancel(&mut app.shell.tiles.drag)
}

/// The ids of the tiles currently shown: the active tab of every visible
/// grid pane (in deterministic pane order, shadowed panes excluded) followed
/// by every detached tab window. Hidden dock stacks are not included, and a
/// tab present both inline and detached appears once.
pub fn shown_ids(app: &App) -> Vec<String> {
    let tiles = &app.shell.tiles;
    let maximized = tiles.grid.maximized();
    let mut ids = Vec::new();
    for (pane, stack) in tiles.grid.panes.iter() {
        if maximized.is_some_and(|m| m != *pane) {
            continue;
        }
        if let Some(id) = stack.tabs.get(stack.active) {
            if !ids.iter().any(|shown| shown == id) {
                ids.push(id.clone());
            }
        }
    }
    for (_, what) in &app.shell.windows.detached {
        if let crate::shell::windows::Detached::Tab(tab) = what {
            if !ids.iter().any(|shown| shown == tab) {
                ids.push(tab.clone());
            }
        }
    }
    ids
}

/// Focuses an existing tab: selects it in the grid, or focuses its detached
/// window when it lives there. Tabs in neither place are ignored.
pub fn focus_tab(app: &mut App, id: &str) -> Task<Message> {
    if let Some((pane, index)) = app.shell.tiles.find(id) {
        app.shell.tiles.select(pane, index);
        Task::none()
    } else if app.shell.windows.is_detached(id) {
        windows::update(app, windows::Msg::Show(id.to_owned()))
    } else {
        Task::none()
    }
}

/// Closes an existing tab the same way its Remove action does: it is removed
/// from the grid (unless it is the last remaining tile) and a detached
/// window hosting it is dismissed. Tabs in neither place are ignored.
pub fn close_tab(app: &mut App, id: &str) -> Task<Message> {
    windows::update(app, windows::Msg::Remove(id.to_owned()))
}
