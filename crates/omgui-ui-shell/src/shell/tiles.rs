//! Tile catalog and pane-grid rendering; layout state lives in `state`, and
//! single-tab dragging in `drag`.

mod catalog;
mod drag;

pub use catalog::{REVEAL_COMMAND, open as open_catalog, reveal};

use omgui_ui_core::shell::tiles::{Edit, MAX_RATIO, MIN_RATIO, Msg, Stack, Tiles, drag as drag_state, edits_layout};
use omgui_ui_profiles::profiles::StateAccess as _;
use omgui_ui_session::sessions::StateAccess as _;
use omgui_settings::app::{Instances, TileDef, parse_tile_tab, tile_tab};
use std::borrow::Cow;

use iced::advanced::layout::{self, Layout as WidgetLayout};
use iced::advanced::renderer::{self, Renderer as _};
use iced::advanced::widget::{Operation, Tree, Widget, operation::{Outcome, Scrollable, scrollable as scroll_op}};
use iced::widget::operation::{self, AbsoluteOffset};
use iced::widget::pane_grid::{self, Axis, Direction, Pane};
use iced::widget::{Id, button, column, container, mouse_area, row, sensor, space, stack, text};
use iced::{Alignment, Element, Fill, Length, Point, Rectangle, Renderer, Size, Task, Theme, Vector, mouse};
use omgui_settings::app::Layout;

use omgui_ui_core::app::{App, Message};
use omgui_ui_core::shell::windows::{Detached, Msg as WindowMsg};
use omgui_ui_kit::icons::{Icon, tinted};
use omgui_ui_kit::style::{self, ButtonKind, Surface, Tone};
use omgui_ui_kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, pad_x, sp, width};
use omgui_ui_kit::widgets::{Tab, icon_button, label, menu_row, popover, scrollable, tab_scroll, text_button, tile_tab_group_id, tile_tab_strip, width_responsive};
use crate::shell::{button_bars, chat_first, windows};
use omgui_ui_chat::chat;
use omgui_ui_panels::panels;

const MIN_PANE_SIZE: f32 = 50.0;
const WHEEL_LINE: f32 = 40.0;

fn edit_label(edit: Edit) -> &'static str {
    match edit {
        Edit::Add => "Add tile",
        Edit::Split(Direction::Left) => "Split left",
        Edit::Split(Direction::Right) => "Split right",
        Edit::Split(Direction::Up) => "Split up",
        Edit::Split(Direction::Down) => "Split down",
        Edit::Replace => "Replace tile",
    }
}

const EDITS: [(&str, Edit); 6] = [
    ("add", Edit::Add), ("right", Edit::Split(Direction::Right)), ("down", Edit::Split(Direction::Down)),
    ("left", Edit::Split(Direction::Left)), ("up", Edit::Split(Direction::Up)), ("replace", Edit::Replace),
];
const DIRECTIONS: [(&str, Direction); 4] = [("left", Direction::Left), ("right", Direction::Right), ("up", Direction::Up), ("down", Direction::Down)];
const RESIZE_STEPS: [(&str, &str, f32); 2] = [("grow", "Enlarge active pane", 0.05), ("shrink", "Shrink active pane", -0.05)];

/// A built-in tile's immutable presentation strategy, supplied by the product.
pub struct Kind {
    pub id: &'static str,
    pub title: &'static str,
    pub icon: Option<Icon>,
    pub view: for<'a> fn(&'a App) -> Element<'a, Message>,
}

/// Product-owned built-ins; profile tiles remain runtime-defined.
pub struct Catalog(pub &'static [Kind]);

pub fn composer_view(app: &App) -> Element<'_, Message> {
    if app.profiles().profile.chat_first { chat_first::composer(app) } else { chat::view_composer(app, app.sessions().active.as_ref()) }
}

pub fn side_questions_view(app: &App) -> Element<'_, Message> {
    let body = panels::btw::view(app);
    if !app.profiles().profile.chat_first { return body; }
    container(column![label("Side questions", T::Heading, Tone::Normal), container(body).height(Fill)].spacing(sp(Sp::M)))
        .width(Fill).height(Fill).padding(sp(Sp::M)).style(style::container(Surface::Side)).into()
}


fn msg(m: Msg) -> Message { Message::Shell(omgui_ui_core::shell::Msg::Tiles(m)) }
fn windows_msg(m: WindowMsg) -> Message { Message::Shell(omgui_ui_core::shell::Msg::Window(m)) }

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    if app.shell.layout_locked && edits_layout(&msg) {
        return Task::none();
    }
    // Closing the inline placeholder of a detached tab keeps its window, so only a sole inline tab is guarded.
    if let Msg::Close(pane, index) = msg
        && app.shell.tiles.can_close(pane)
        && let Some(id) = app.shell.tiles.grid.get(pane).and_then(|stack| stack.tabs.get(index)).cloned()
        && !app.shell.windows.is_detached(&id)
        && omgui_ui_surfaces::editor::close_blocked(app, &id)
    {
        return Task::none();
    }
    match msg {
        Msg::Drag(msg) => return drag::update(app, msg),
        Msg::Menu(pane, side) => {
            set_menu(app, pane, side.map_or(Edit::Add, Edit::Split));
            // Commands can target a pane whose tab strip is not currently shown.
            if app.profiles().profile.chat_first && app.shell.tiles.menu.is_some_and(|(target, _)| target == pane) {
                app.shell.arranging_tiles = true;
            }
        }
        Msg::EditMenu(pane, edit) => set_menu(app, pane, edit),
        Msg::AddKind(pane, id) => {
            if let Some((_, edit)) = app.shell.tiles.menu.take().filter(|(target, _)| *target == pane) {
                return edit_kind(app, pane, edit, &id);
            }
        }
        Msg::EditKind(pane, edit, id) => {
            app.shell.tiles.menu = None;
            return edit_kind(app, pane, edit, &id);
        }
        Msg::Reset => {
            let layout = if app.profiles().profile.chat_first { Layout::chat_first() } else { Layout::default() };
            let tiles = &mut app.shell.tiles;
            let windows = std::mem::take(&mut tiles.windows);
            let revision = tiles.revision.wrapping_add(1);
            *tiles = Tiles::from_layout(&layout);
            tiles.revision = revision;
            for win in &windows {
                if !tiles.contains(&win.tab) {
                    tiles.open(&win.tab, false);
                }
            }
            tiles.windows = windows;
        }
        other => {
            let tiles = &mut app.shell.tiles;
            match other {
                Msg::Focus(pane) => {
                    if tiles.menu.is_some_and(|(target, _)| target != pane) { tiles.menu = None; }
                    tiles.focus_pane(pane);
                }
                Msg::Select(pane, index) => return select_tab(app, pane, index),
                Msg::Close(pane, index) => { tiles.close(pane, index); }
                Msg::HidePane(pane) => tiles.hide_pane(pane),
                Msg::RestoreHidden => {
                    if tiles.restore_last_hidden() && let Some(pane) = tiles.focus {
                        return super::session_tiles::load_active(app, pane);
                    }
                }
                Msg::RevealHidden(id) => {
                    if tiles.restore_tab(&id) { return super::session_tiles::load_tab(app, &id) }
                }
                Msg::MoveTile(pane, direction) => {
                    if let Some((index, target, insert)) = tiles.grid.get(pane).and_then(|source| {
                        let target = tiles.grid.adjacent(pane, direction)?;
                        Some((source.active, target, tiles.grid.get(target)?.tabs.len()))
                    }) {
                        tiles.move_tab(pane, index, target, insert);
                    }
                }
                Msg::ReorderTile(pane, insert) => {
                    if let Some(index) = tiles.grid.get(pane).map(|stack| stack.active) {
                        tiles.move_tab(pane, index, pane, insert);
                    }
                }
                Msg::SwapPane(pane, direction) => {
                    if let Some(neighbor) = tiles.grid.adjacent(pane, direction) {
                        tiles.grid.swap(pane, neighbor);
                        tiles.touch();
                    }
                }
                Msg::ToggleArrange => {
                    app.shell.arranging_tiles = !app.shell.arranging_tiles;
                    tiles.menu = None;
                    drag_state::cancel(&mut tiles.drag);
                    app.shell.picker = None;
                }
                Msg::DismissMenu(pane) => {
                    if tiles.menu.is_some_and(|(target, _)| target == pane) { tiles.menu = None; }
                }
                Msg::Maximize(pane) => tiles.toggle_maximize(pane),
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
                Msg::RevealActive(pane) => {
                    let Some(stack) = tiles.grid.get(pane) else { return Task::none() };
                    return iced::advanced::widget::operate(RevealTab {
                        strip: strip_id(pane).into(),
                        group: tile_tab_group_id(&pill_id(pane, &stack.tabs[stack.active])),
                        viewport: None,
                        delta: 0.0,
                    });
                }
                Msg::Drag(_) | Msg::Menu(..) | Msg::EditMenu(..) | Msg::AddKind(..) | Msg::EditKind(..) | Msg::Reset => unreachable!(),
                Msg::ToggleLock => {
                    let locked = !app.shell.layout_locked;
                    if app.edit_config("tile layout lock", |config| config.layout_locked = locked).is_some() {
                        app.shell.set_layout_locked(locked);
                    }
                }
            }
        }
    }
    Task::none()
}

fn set_menu(app: &mut App, pane: Pane, edit: Edit) {
    let tiles = &mut app.shell.tiles;
    if tiles.grid.get(pane).is_none() { return; }
    tiles.focus_pane(pane);
    tiles.menu = (tiles.menu != Some((pane, edit))).then_some((pane, edit));
    if tiles.menu.is_some() {
        app.shell.picker = None;
    }
}

fn edit_kind(app: &mut App, pane: Pane, edit: Edit, id: &str) -> Task<Message> {
    if title(app, id).is_none() || !available(app, id) { return Task::none(); }
    if edit == Edit::Replace
        && let Some(old) = app.shell.tiles.grid.get(pane).and_then(|stack| stack.tabs.get(stack.active)).cloned()
        && !app.shell.windows.is_detached(&old)
        && omgui_ui_surfaces::editor::close_blocked(app, &old)
    {
        return Task::none();
    }
    let tiles = &mut app.shell.tiles;
    match edit {
        Edit::Add => tiles.add(pane, id, None),
        Edit::Split(side) => tiles.add(pane, id, Some(side)),
        Edit::Replace => tiles.replace(pane, id),
    }
    if matches!(app.shell.screen, Some(s) if Some(s) == id.strip_prefix("screen.")) {
        app.shell.screen = None;
    }
    if let Some(id) = omgui_ui_core::shell::tiles::chat_session(id) {
        return super::session_tiles::load(app, id);
    }
    Task::none()
}

pub(super) fn arrange_bar(app: &App) -> Element<'_, Message> {
    let restore = app.shell.tiles.hidden_stacks().next().map(|_| text_button("Restore hidden pane", ButtonKind::Ghost, Some(msg(Msg::RestoreHidden))));
    let done = text_button("Done", ButtonKind::Secondary, Some(Message::Run("layout.arrange.toggle".into())));
    let hint = label("Drag tabs or pane handles, or use Arrange tiles commands in the palette.", T::Caption, Tone::Muted).width(Fill);
    container(row![label("Arrange tiles", T::Label, Tone::Normal), hint, restore, done].spacing(sp(Sp::M)).align_y(Alignment::Center))
        .padding([sp(Sp::Xs), sp(Sp::M)]).width(Fill).style(style::container(Surface::Side)).into()
}

pub fn arrange_commands(app: &App) -> Vec<(String, String)> {
    if !app.shell.arranging_tiles || app.shell.layout_locked { return Vec::new(); }
    let tiles = &app.shell.tiles;
    let Some(pane) = tiles.focus else { return Vec::new(); };
    let Some(stack) = tiles.grid.get(pane) else { return Vec::new(); };
    let mut rows = Vec::new();
    for (&other, stack) in &tiles.grid.panes {
        if other != pane {
            let id = &stack.tabs[stack.active];
            rows.push((format!("focus.{id}"), format!("Focus {} pane", title(app, id).unwrap_or(id))));
        }
    }
    for (key, label, step) in RESIZE_STEPS {
        if tiles.resize_step(pane, step).is_some() {
            rows.push((key.into(), label.into()));
        }
    }
    if tiles.grid.len() > 1 {
        rows.push(("hide".into(), "Hide active pane".into()));
    }
    for hidden in tiles.hidden_stacks() {
        let id = &hidden.tabs[hidden.active];
        rows.push((format!("restore.{id}"), format!("Restore {} pane", title(app, id).unwrap_or(id))));
    }
    let id = &stack.tabs[stack.active];
    if !app.shell.windows.is_detached(id) {
        rows.push((format!("detach.{id}"), format!("Open {} in a window", title(app, id).unwrap_or(id))));
    }
    for (_, window) in &app.shell.windows.detached {
        if let Detached::Tab(tab) = window {
            rows.push((format!("reattach.{tab}"), format!("Reattach {}", title(app, tab).unwrap_or(tab))));
        }
    }
    for (name, direction) in DIRECTIONS {
        if tiles.grid.adjacent(pane, direction).is_some() {
            rows.push((format!("move.{name}"), format!("Move active tile into pane {name}")));
            rows.push((format!("swap.{name}"), format!("Swap pane with pane {name}")));
        }
    }
    if stack.active > 0 {
        rows.push(("reorder.previous".into(), "Move active tile earlier in its pane".into()));
    }
    if stack.active + 1 < stack.tabs.len() {
        rows.push(("reorder.next".into(), "Move active tile later in its pane".into()));
    }
    for (id, title, _) in kinds(app).filter(|(id, ..)| available(app, id)) {
        for (name, edit) in EDITS {
            let label = match edit {
                Edit::Add => format!("Add {title} to pane"),
                Edit::Split(_) => format!("{} with {title}", edit_label(edit)),
                Edit::Replace => format!("Replace active tile with {title}"),
            };
            rows.push((format!("{name}.{id}"), label));
        }
    }
    rows
}

pub fn arrange_command(app: &mut App, arg: &str) -> Task<Message> {
    if !app.shell.arranging_tiles || app.shell.layout_locked { return Task::none(); }
    let Some(pane) = app.shell.tiles.focus else { return Task::none(); };
    let (action, value) = arg.split_once('.').unwrap_or((arg, ""));
    let tile = match action {
        "hide" => Msg::HidePane(pane),
        "restore" => Msg::RevealHidden(value.to_owned()),
        "focus" => {
            let Some((pane, index)) = app.shell.tiles.find(value) else { return Task::none(); };
            Msg::Select(pane, index)
        }
        "detach" => {
            if !app.shell.tiles.contains(value) { return Task::none(); }
            return windows::update(app, WindowMsg::Detach(value.to_owned()));
        }
        "reattach" => return windows::update(app, WindowMsg::ReattachTab(value.to_owned())),
        "reorder" => {
            let Some(stack) = app.shell.tiles.grid.get(pane) else { return Task::none(); };
            let index = match value {
                "previous" if stack.active > 0 => stack.active - 1,
                "next" if stack.active + 1 < stack.tabs.len() => stack.active + 1,
                _ => return Task::none(),
            };
            Msg::ReorderTile(pane, index)
        }
        "move" | "swap" => {
            let Some((_, direction)) = DIRECTIONS.into_iter().find(|&(name, _)| name == value) else { return Task::none(); };
            if action == "move" { Msg::MoveTile(pane, direction) } else { Msg::SwapPane(pane, direction) }
        }
        "grow" | "shrink" => {
            let Some((_, _, step)) = RESIZE_STEPS.into_iter().find(|&(key, _, _)| key == action) else { return Task::none(); };
            let Some((split, ratio)) = app.shell.tiles.resize_step(pane, step) else { return Task::none(); };
            Msg::Resize(split, ratio)
        }
        _ => {
            let Some((_, edit)) = EDITS.into_iter().find(|&(name, _)| name == action) else { return Task::none(); };
            Msg::EditKind(pane, edit, value.to_owned())
        }
    };
    update(app, tile)
}

fn strip_id(pane: Pane) -> String { format!("omgui-tiles-strip-{pane:?}") }
pub fn add_tile_id(pane: Pane) -> String { format!("omgui-tiles-add-{pane:?}") }

fn pill_id(pane: Pane, tile: &str) -> String { format!("omgui-tiles-pill-{pane:?}-{tile}") }

fn select_tab(app: &mut App, pane: Pane, index: usize) -> Task<Message> {
    app.shell.tiles.select(pane, index);
    super::session_tiles::load_active(app, pane).chain(focus_keyboard(app, pane))
}

pub(super) fn focus_keyboard(app: &App, pane: Pane) -> Task<Message> {
    let Some(stack) = app.shell.tiles.grid.get(pane) else { return Task::none() };
    let tab = &stack.tabs[stack.active];
    if !app.shell.windows.is_detached(tab) {
        use omgui_ui_core::shell::tiles::chat_session;
        let focus = match tab.as_str() {
            "chat" if app.shell.screen.is_none() && !app.shell.tiles.contains("composer")
                && !app.shell.windows.is_detached("composer") => chat::focus_editor(app, app.sessions().active.as_ref()),
            "composer" => chat::focus_editor(app, app.sessions().active.as_ref()),
            other => chat_session(other).filter(|id| !super::session_tiles::primary_owns(app, id))
                .and_then(|id| chat::focus_editor(app, Some(&omgui_bus::SessionId::from(id)))),
        };
        if let Some(focus) = focus { return focus; }
    }
    // Focusing an absent pill (e.g. a hidden single-tab header) unfocuses the old editor.
    operation::focus(pill_id(pane, tab))
}

struct RevealTab {
    strip: Id,
    group: Id,
    viewport: Option<(Rectangle, f32)>,
    delta: f32,
}

impl Operation<Message> for RevealTab {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<Message>)) { operate(self); }

    fn scrollable(&mut self, id: Option<&Id>, bounds: Rectangle, content: Rectangle, translation: Vector, _: &mut dyn Scrollable) {
        if id == Some(&self.strip) && content.width > bounds.width {
            self.viewport = Some((bounds, translation.x));
        }
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if id == Some(&self.group) && let Some((viewport, offset)) = self.viewport {
            let left = bounds.x - offset - viewport.x;
            let right = left + bounds.width - viewport.width;
            self.delta = if left < 0.0 || bounds.width > viewport.width { left } else { right.max(0.0) };
        }
    }

    fn finish(&self) -> Outcome<Message> {
        if self.delta == 0.0 { return Outcome::None; }
        Outcome::Chain(Box::new(scroll_op::scroll_by(self.strip.clone(), AbsoluteOffset { x: self.delta, y: 0.0 })))
    }
}

fn pane_tab_scroll<'a>(pane: Pane, selected: &'a str, strip: Element<'a, Message>) -> Element<'a, Message> {
    let scroll = mouse_area(tab_scroll(strip).id(strip_id(pane)))
        .on_scroll(move |delta| msg(Msg::StripWheel(pane, delta)));
    sensor(scroll).key_ref(selected)
        .on_show(move |_| msg(Msg::RevealActive(pane)))
        .on_resize(move |_| msg(Msg::RevealActive(pane))).into()
}

pub fn kinds(app: &App) -> impl Iterator<Item = (Cow<'_, str>, &str, Option<Icon>)> + '_ {
    app.state::<Catalog>().0.iter().map(|kind| (Cow::Borrowed(kind.id), kind.title, kind.icon)).chain(
        button_bars::tile_bars(app).map(|bar| (Cow::Owned(format!("{}{}", button_bars::TILE_PREFIX, bar.id)), bar.id.as_str(), Some(Icon::Play))),
    ).chain(app.profiles().profile.tiles.iter().map(|def| (Cow::Owned(profile_tile_tab(app, def)), def.title.as_str(), def.icon.as_deref().and_then(Icon::parse))))
}

/// The tab a profile tile opens in: its only one, or the first free numbered instance.
fn profile_tile_tab(app: &App, def: &TileDef) -> String {
    match def.instances {
        Instances::Single => tile_tab(&def.id),
        Instances::Multi => (1u32..).map(|n| format!("{}#{n}", tile_tab(&def.id)))
            .find(|tab| !app.shell.tiles.holds(tab) && !app.shell.windows.is_detached(tab)).expect("a free instance number"),
    }
}

fn profile_tile<'a>(app: &'a App, id: &str) -> Option<&'a TileDef> {
    let (id, n) = parse_tile_tab(id)?;
    app.profiles().profile.tiles.iter().find(|def| def.id == id && n.is_some() == (def.instances == Instances::Multi))
}

/// The title of a kind, if it is catalogued.
pub fn title<'a>(app: &'a App, id: &str) -> Option<&'a str> {
    kind_label(app, id).map(|(title, _)| title)
}

pub(crate) fn kind_label<'a>(app: &'a App, id: &str) -> Option<(&'a str, Option<Icon>)> {
    if let Some(session) = omgui_ui_core::shell::tiles::chat_session(id) {
        return Some((app.sessions().summary(session).map_or("Pinned Chat", |s| s.title.as_str()), Some(Icon::Chat)));
    }
    app.state::<Catalog>().0.iter().find(|kind| kind.id == id).map(|kind| (kind.title, kind.icon))
        .or_else(|| button_bars::tile_bar(app, id).map(|bar| (bar.id.as_str(), Some(Icon::Play))))
        .or_else(|| profile_tile(app, id).map(|def| (def.title.as_str(), def.icon.as_deref().and_then(Icon::parse))))
        .or_else(|| omgui_ui_surfaces::editor::tab_label(app, id))
}

/// Renders a tile by catalog id; unknown ids draw a removable placeholder.
pub fn view_kind<'a>(app: &'a App, id: &str) -> Element<'a, Message> {
    if let Some(session) = omgui_ui_core::shell::tiles::chat_session(id) {
        return super::session_tiles::view(app, session);
    }
    if let Some(bar) = button_bars::tile_bar(app, id) { return button_bars::tile(app, bar) }
    if let Some(editor) = omgui_ui_surfaces::editor::view(app, id) { return editor }
    if profile_tile(app, id).is_some() && let Some(tile) = omgui_ui_profiles::tiles::view(app, id) { return tile }
    app.state::<Catalog>().0.iter().find(|kind| kind.id == id).map_or_else(
        || unknown_kind(id, app.shell.tiles.find(id).filter(|(pane, _)| app.shell.tiles.can_close(*pane)).map(|(pane, index)| msg(Msg::Close(pane, index))), app.shell.layout_locked),
        |kind| (kind.view)(app),
    )
}

pub(crate) fn unknown_kind<'a>(id: &str, on_remove: Option<Message>, locked: bool) -> Element<'a, Message> {
    let remove = (!locked).then(|| text_button("Remove", ButtonKind::Secondary, on_remove));
    container(column![label(format!("Unknown tile `{id}`"), T::Body, Tone::Muted), remove].spacing(sp(Sp::S)).align_x(Alignment::Center)).center(Fill).into()
}

pub fn view(app: &App) -> Element<'_, Message> {
    if app.profiles().profile.chat_first && !app.shell.arranging_tiles {
        return container(width_responsive(move |available| {
            if app.profiles().profile.compact_sessions && chat_first::compact_width(available)
                && let Some(default) = app.shell.tiles.chat_first_grid()
            {
                let inspector = default.inspector.and_then(|pane| Some(pane_body(app, pane, app.shell.tiles.grid.get(pane)?)));
                let chat = container(chat_first::chat(app, true, inspector)).style(style::container(Surface::Ground));
                return crate::ground::tile(app, default.chat, chat);
            }
            grid_view(app, false)
        })).width(Fill).height(Fill).into();
    }
    grid_view(app, true)
}

pub(super) fn compact_picker_available(app: &App) -> bool {
    app.profiles().profile.chat_first && app.profiles().profile.compact_sessions
        && !app.shell.arranging_tiles && app.shell.tiles.chat_first_grid().is_some()
}

fn grid_view(app: &App, full_controls: bool) -> Element<'_, Message> {
    let tiles = &app.shell.tiles;
    let editable = !app.shell.layout_locked;
    let show_single_tab = full_controls || app.profiles().profile.show_single_tab;
    let spacing = if full_controls { sp(Sp::Xs) } else { style::TILE_DIVIDER_WIDTH };
    let split = tiles.grid.len() > 1 && tiles.grid.maximized().is_none();
    let grid = pane_grid::PaneGrid::new(&tiles.grid, |pane: Pane, stack: &Stack, _maximized: bool| {
        let body = pane_body(app, pane, stack);
        let body = if editable { drag::body(app, pane, body) } else { body };
        let content = pane_grid::Content::new(body).style(style::tile_surface(Surface::Ground, split));
        if editable && (show_single_tab || stack.tabs.len() > 1) {
            content.title_bar(title_bar(app, pane, stack, full_controls, split))
        } else if stack.tabs.len() > 1 {
            content.title_bar(locked_title_bar(app, pane, stack, split))
        } else {
            content
        }
    })
    .on_click(|pane| msg(Msg::Focus(pane)))
    .min_size(MIN_PANE_SIZE)
    .spacing(spacing)
    .style(style::pane_grid);
    let grid: Element<'_, Message> = if editable {
        drag::root(app, grid.on_drag(|event| msg(Msg::Drag(drag_state::Msg::Grid(event))))
            .on_resize(sp(Sp::S), |event| msg(Msg::Resize(event.split, event.ratio))))
    } else {
        grid.into()
    };
    // Below the grid's interactive resize/drag previews, but above the window ground.
    stack![grid].push_under(Element::new(SplitDividers {
        splits: split.then(|| tiles.grid.layout()),
        spacing,
    })).into()
}

/// A paint-only layer using the same split geometry and minimum size as PaneGrid.
struct SplitDividers<'a> {
    splits: Option<&'a pane_grid::Node>,
    spacing: f32,
}

impl Widget<Message, Theme, Renderer> for SplitDividers<'_> {
    fn size(&self) -> Size<Length> { Size::new(Fill, Fill) }

    fn layout(&mut self, _: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        let size = limits.resolve(Fill, Fill, Size::ZERO);
        let Some(splits) = self.splits else { return layout::Node::new(size) };
        let thickness = self.spacing.min(style::TILE_DIVIDER_WIDTH);
        let inset = (self.spacing - thickness) / 2.0;
        let extent = Rectangle::with_size(size);
        let lines = splits.split_regions(self.spacing, MIN_PANE_SIZE, size).into_values().filter_map(|(axis, region, ratio)| {
            let gutter = axis.split_line_bounds(region, ratio, self.spacing);
            // Extend the ends to meet perpendicular dividers in a wider gutter.
            let line = match axis {
                Axis::Horizontal => Rectangle { x: gutter.x - inset, y: gutter.y + inset, width: gutter.width + 2.0 * inset, height: thickness },
                Axis::Vertical => Rectangle { x: gutter.x + inset, y: gutter.y - inset, width: thickness, height: gutter.height + 2.0 * inset },
            };
            let line = extent.intersection(&line)?;
            Some(layout::Node::new(line.size()).move_to(Point::new(line.x, line.y)))
        });
        layout::Node::with_children(size, lines.collect())
    }

    fn draw(&self, _: &Tree, renderer: &mut Renderer, theme: &Theme, _: &renderer::Style, layout: WidgetLayout<'_>, _: mouse::Cursor, _: &Rectangle) {
        let Some(_) = self.splits else { return };
        let rule = style::tile_divider_rule(theme);
        for line in layout.children() {
            renderer.fill_quad(renderer::Quad { bounds: line.bounds(), snap: rule.snap, ..renderer::Quad::default() }, rule.color);
        }
    }
}

fn pane_body<'a>(app: &'a App, pane: Pane, stack: &'a Stack) -> Element<'a, Message> {
    let body = match stack.tabs.get(stack.active) {
        Some(id) if app.shell.windows.is_detached(id) => {
            let show = text_button("Show window", ButtonKind::Secondary, Some(windows_msg(WindowMsg::Show(id.clone()))));
            let actions = if app.shell.layout_locked {
                row![show].spacing(sp(Sp::S))
            } else {
                row![show, text_button("Reattach here", ButtonKind::Primary, Some(windows_msg(WindowMsg::ReattachTab(id.clone()))))].spacing(sp(Sp::S))
            };
            let note = column![tinted(Icon::ExternalLink, T::Title, Tone::Muted), label(format!("{} is in its own window", title(app, id).unwrap_or(id)), T::Body, Tone::Normal), actions];
            container(note.spacing(sp(Sp::M)).align_x(Alignment::Center)).center(Fill).into()
        }
        Some(id) => view_kind(app, id),
        None => space().into(),
    };
    crate::ground::tile(app, pane, container(body).width(Fill).height(Fill).clip(true))
}

fn title_bar<'a>(app: &'a App, pane: Pane, stack: &'a Stack, full_controls: bool, split: bool) -> pane_grid::TitleBar<'a, Message> {
    let tiles = &app.shell.tiles;
    let maximized = tiles.grid.maximized() == Some(pane);
    let can_close = tiles.can_close(pane);
    let grip_width = sp(Sp::Xl);
    let height = width(LayoutRole::TileBarHeight);
    let controls = width_responsive(move |available| {
        let tabs = stack.tabs.iter().enumerate().map(|(index, id)| {
            let (label, icon) = kind_label(app, id).unwrap_or((id, None));
            Tab {
                label,
                icon,
                active: index == stack.active,
                on: msg(Msg::Select(pane, index)),
                id: Some(pill_id(pane, id)),
                trailing: (full_controls || index == stack.active).then(|| icon_button(Icon::X, "Close tile", can_close.then(|| msg(Msg::Close(pane, index))))),
            }
        });
        let strip = drag::tab_strip(app, pane, tabs);
        let strip = pane_tab_scroll(pane, &stack.tabs[stack.active], strip);
        let (window, full) = if full_controls {
            let full = icon_button(if maximized { Icon::Minimize } else { Icon::Maximize }, if maximized { "Restore pane" } else { "Maximize pane" }, Some(msg(Msg::Maximize(pane))));
            let window = stack.tabs.get(stack.active).map(|id| {
                let (hint, message) = if app.shell.windows.is_detached(id) {
                    ("Reattach here", WindowMsg::ReattachTab(id.clone()))
                } else {
                    ("Open in a window", WindowMsg::Detach(id.clone()))
                };
                icon_button(Icon::ExternalLink, hint, Some(windows_msg(message)))
            });
            (window, Some(full))
        } else {
            (None, None)
        };
        let actions = row![add_tile_button(app, pane, false), window, full].spacing(sp(Sp::Xs));
        let controls = row![space().width(0).height(height), strip, actions].align_y(Alignment::Center);
        container(controls).width((available - grip_width).max(0.0)).into()
    });
    pane_grid::TitleBar::new(Element::new(Grip(grip_width)))
        .controls(controls)
        .always_show_controls()
        .style(style::tile_surface(Surface::Side, split))
}

pub(super) fn add_tile_button(app: &App, pane: Pane, labeled: bool) -> Element<'_, Message> {
    let on = msg(Msg::EditMenu(pane, Edit::Add));
    let anchor = if labeled {
        let kind = ButtonKind::Ghost;
        let content = row![tinted(Icon::Plus, T::Body, Tone::Muted), label("Add tile", T::Label, Tone::Muted).wrapping(text::Wrapping::None)]
            .spacing(sp(Sp::Xs)).align_y(Alignment::Center);
        button(content).padding(style::button_padding(kind, sp(Sp::Xs))).style(style::button(kind)).on_press(on).into()
    } else {
        icon_button(Icon::Plus, "Add tile", Some(on))
    };
    let menu = app.shell.tiles.menu.filter(|(target, _)| *target == pane).map(|_| menu_view(app, pane));
    container(popover(anchor, menu).own_width().on_dismiss(msg(Msg::DismissMenu(pane)))).id(add_tile_id(pane)).into()
}

/// The compact, horizontally scrollable tab switcher shown instead of the full
/// pane chrome while the layout is locked: selection only, no grip, add, close,
/// detach, or maximize controls.
fn locked_title_bar<'a>(app: &'a App, pane: Pane, stack: &'a Stack, split: bool) -> pane_grid::TitleBar<'a, Message> {
    let tabs = stack.tabs.iter().enumerate().map(|(index, id)| {
        let (label, icon) = kind_label(app, id).unwrap_or((id, None));
        Tab {
            label,
            icon,
            active: index == stack.active,
            on: msg(Msg::Select(pane, index)),
            id: Some(pill_id(pane, id)),
            trailing: None,
        }
    });
    let strip = pane_tab_scroll(pane, &stack.tabs[stack.active], tile_tab_strip(tabs));
    let controls: Element<'a, Message> = container(row![space().width(0).height(width(LayoutRole::TileBarHeight)), strip].align_y(Alignment::Center))
        .width(Fill).padding(pad_x(Sp::S)).into();
    pane_grid::TitleBar::new(space())
        .controls(controls)
        .always_show_controls()
        .style(style::tile_surface(Surface::Side, split))
}
// Paint the grip in the gap left by the right-aligned controls.
struct Grip(f32);

impl Widget<Message, Theme, Renderer> for Grip {
    fn size(&self) -> Size<Length> { Size::new(0.0.into(), width(LayoutRole::TileBarHeight).into()) }

    fn layout(&mut self, _: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(Size::new(0.0, width(LayoutRole::TileBarHeight).min(limits.max().height)))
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
    let edit = app.shell.tiles.menu.filter(|(p, _)| *p == pane).map_or(Edit::Add, |(_, edit)| edit);
    let choices = EDITS.iter().filter(|&&(_, choice)| {
        choice == edit || !matches!(choice, Edit::Split(Direction::Left | Direction::Up))
    }).map(|&(_, choice)| {
        menu_row(None, edit_label(choice), edit == choice, msg(Msg::EditMenu(pane, choice)))
    });
    let hide = (app.shell.tiles.grid.len() > 1).then(|| menu_row(None, "Hide pane", false, msg(Msg::HidePane(pane))));
    let heading = label(edit_label(edit), T::Caption, Tone::Muted);
    let chats = super::session_tiles::choices(app).into_iter().filter_map(|session| {
        let id = format!("{}{}", omgui_ui_core::shell::tiles::SESSION_CHAT_PREFIX, session.id);
        available(app, &id).then(|| menu_row(Some(Icon::Chat), format!("Chat: {}", super::session_tiles::name(session)),
            false, msg(Msg::AddKind(pane, id))))
    }).take(5);
    let mut rows = chats.chain(kinds(app).filter(|(id, ..)| available(app, id)).map(|(id, title, icon)| {
        menu_row(icon, title, false, msg(Msg::AddKind(pane, id.into_owned())))
    })).peekable();
    let mut list = column![].extend(choices).push(hide).push(heading).spacing(sp(Sp::Xs));
    if rows.peek().is_none() {
        list = list.push(label("No more tiles", T::Caption, Tone::Faint));
    } else {
        for row in rows { list = list.push(row); }
    }
    container(scrollable(list).height(Length::Shrink).width(Fill)).style(style::container(Surface::Popup))
        .width(width(LayoutRole::NavWidth)).max_height(width(LayoutRole::BarHeight) * 10.0).padding(sp(Sp::S)).into()
}

pub(super) fn cancel_drag(app: &mut App) -> bool {
    drag_state::cancel(&mut app.shell.tiles.drag)
}

/// Focuses an existing tab: selects it in the grid, or focuses its detached
/// window when it lives there. Tabs in neither place are ignored.
pub fn focus_tab(app: &mut App, id: &str) -> Task<Message> {
    if let Some((pane, index)) = app.shell.tiles.find(id) {
        select_tab(app, pane, index)
    } else if app.shell.windows.is_detached(id) {
        windows::update(app, WindowMsg::Show(id.to_owned()))
    } else {
        Task::none()
    }
}

/// Closes an existing tab the same way its Remove action does: it is removed
/// from the grid (unless it is the last remaining tile) and a detached
/// window hosting it is dismissed. Tabs in neither place are ignored.
pub fn close_tab(app: &mut App, id: &str) -> Task<Message> {
    windows::update(app, WindowMsg::Remove(id.to_owned()))
}
