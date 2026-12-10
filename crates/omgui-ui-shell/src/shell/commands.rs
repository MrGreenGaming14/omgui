use iced::keyboard::{Modifiers, key::Named};
use iced::widget::{operation, pane_grid};
use iced::Task;
use omgui_ui_core::app::{App, Message};
use omgui_ui_core::commands::{Command, unknown};
use omgui_ui_core::shell::keymap::{ChordKey::{Char as C, Named as N}, PRIMARY};
use omgui_ui_core::shell::{Msg as ShellMsg, TAB_COMMAND, palette, sidebar as sidebar_state, tiles::Msg as TileMsg, windows::{Msg as WindowMsg, SettingsTab}};
use omgui_ui_session::sessions::StateAccess as _;
use omgui_ui_settings::settings;
use omgui_ui_tools::tools;

use omgui_ui_core::shell::open_tab;
use super::{sidebar, tiles, update, windows, workspace};

const NONE: Modifiers = Modifiers::empty();
const SHIFT: Modifiers = Modifiers::SHIFT;
const CTRL: Modifiers = Modifiers::CTRL;
const FOCUS_MODS: Modifiers = CTRL.union(Modifiers::ALT);

fn tile_menu(app: &mut App, side: Option<pane_grid::Direction>) -> Task<Message> {
    let Some(pane) = app.shell.tiles.focus else { return Task::none() };
    tiles::update(app, TileMsg::Menu(pane, side))
}

fn tile_focus(app: &mut App, direction: pane_grid::Direction) -> Task<Message> {
    let Some(pane) = app.shell.tiles.focus.and_then(|pane| app.shell.tiles.grid.adjacent(pane, direction)) else { return Task::none() };
    let focused = tiles::update(app, TileMsg::Focus(pane));
    focused.chain(tiles::focus_keyboard(app, pane))
}

fn open_help(app: &mut App, page: &str) -> Task<Message> {
    let url = match page {
        "start" => "https://github.com/MrGreenGaming14/omp-gui/blob/main/docs/first-run.md",
        "docs" => "https://github.com/MrGreenGaming14/omp-gui/blob/main/docs/README.md",
        _ => return unknown(app, "help.", page),
    };
    app.shell.sidebar.machines_open = false;
    app.open_link(url);
    Task::none()
}

pub const COMMANDS: &[Command] = &[
    Command::new("activity.pins.open", "Customize activity bar", "Commands", |app, _| windows::update(app, WindowMsg::OpenSettings(SettingsTab::Workspace))),
    Command::new("session.new", "New session", "Commands", |app, _| sidebar::new_session(app)).slash("new", "Start a new session").keys(&[(C('n'), PRIMARY)]),
    Command::new("panel.toggle", "Toggle dock", "Commands", |app, _| tiles::update(app, TileMsg::ToggleDock)).keys(&[(C('b'), PRIMARY)]),
    Command::new("tile.close", "Close active tile", "Commands", |app, _| {
        let Some(pane) = app.shell.tiles.focus.filter(|&pane| app.shell.tiles.can_close(pane)) else { return Task::none() };
        let Some(stack) = app.shell.tiles.grid.get(pane) else { return Task::none() };
        let active = stack.active;
        tiles::update(app, TileMsg::Close(pane, active))
    }),
    Command::new("tile.split.left", "Split pane left", "Commands", |app, _| tile_menu(app, Some(pane_grid::Direction::Left))).keys(&[(N(Named::ArrowLeft), PRIMARY)]),
    Command::new("tile.split.right", "Split pane right", "Commands", |app, _| tile_menu(app, Some(pane_grid::Direction::Right))).keys(&[(N(Named::ArrowRight), PRIMARY)]),
    Command::new("tile.split.up", "Split pane up", "Commands", |app, _| tile_menu(app, Some(pane_grid::Direction::Up))).keys(&[(N(Named::ArrowUp), PRIMARY)]),
    Command::new("tile.split.down", "Split pane down", "Commands", |app, _| tile_menu(app, Some(pane_grid::Direction::Down))).keys(&[(N(Named::ArrowDown), PRIMARY)]),
    Command::new("tile.add", "Add tile", "Commands", |app, _| tile_menu(app, None)),
    Command::new("tile.maximize", "Maximize or restore pane", "Commands", |app, _| {
        let Some(pane) = app.shell.tiles.focus else { return Task::none() };
        tiles::update(app, TileMsg::Maximize(pane))
    }),
    Command::new("tile.focus.left", "Focus pane to the left", "Commands", |app, _| tile_focus(app, pane_grid::Direction::Left)).keys(&[(N(Named::ArrowLeft), FOCUS_MODS)]),
    Command::new("tile.focus.right", "Focus pane to the right", "Commands", |app, _| tile_focus(app, pane_grid::Direction::Right)).keys(&[(N(Named::ArrowRight), FOCUS_MODS)]),
    Command::new("tile.focus.up", "Focus pane above", "Commands", |app, _| tile_focus(app, pane_grid::Direction::Up)).keys(&[(N(Named::ArrowUp), FOCUS_MODS)]),
    Command::new("tile.focus.down", "Focus pane below", "Commands", |app, _| tile_focus(app, pane_grid::Direction::Down)).keys(&[(N(Named::ArrowDown), FOCUS_MODS)]),
    Command::new("layout.reset", "Reset layout", "Commands", |app, _| tiles::update(app, TileMsg::Reset)),
    Command::new("layout.arrange.toggle", "", "Commands", |app, _| tiles::update(app, TileMsg::ToggleArrange))
        .each(|app| vec![(String::new(), (if app.shell.arranging_tiles { "Finish arranging tiles" } else { "Arrange tiles" }).to_owned())]),
    Command::new("tile.arrange.", "", "Arrange tiles", tiles::arrange_command).each(tiles::arrange_commands),
    Command::new("layout.lock.toggle", "", "Commands", |app, _| tiles::update(app, TileMsg::ToggleLock))
        .keys(&[(C('l'), PRIMARY.union(SHIFT))])
        .each(|app| vec![(String::new(), (if app.shell.layout_locked { "Unlock tile layout" } else { "Lock tile layout" }).to_owned())]),
    Command::new("panel.agents", "Open Live Agents tab", "Commands", |app, _| open_tab(app, "agents")).keys(&[(C('a'), Modifiers::ALT)]),
    Command::new(settings::projects::notes::COMMAND, "Open notes", "Commands", |app, _| settings::projects::notes::open_active(app)),
    Command::new("project.tabs.toggle", "", "Commands", |app, _| workspace::toggle_tabs(app))
    .each(|app| vec![(String::new(), (if app.shell.workspace.project_tabs { "Hide project tabs" } else { "Show project tabs" }).to_owned())]),
    Command::new("palette.toggle", "Command palette", "Commands", |app, _| update(app, ShellMsg::Palette(palette::Message::Toggle))).keys(&[(C('k'), PRIMARY)]),
    Command::new("panel.catalog", "Open panel chooser", "Commands", |app, _| tiles::open_catalog(app)).keys(&[(C('p'), PRIMARY.union(SHIFT))]),
    Command::new("help.", "", "Help", open_help)
        .each(|_| vec![("start".into(), "Help: Getting started".into()), ("docs".into(), "Help: User documentation".into())]),
    Command::new(tiles::REVEAL_COMMAND, "", "Panels", tiles::reveal).hidden(),
    Command::new(TAB_COMMAND, "", "Commands", open_tab)
        .each(|app| tiles::kinds(app).filter(|(id, ..)| !matches!(id.as_ref(), "agents" | "jam.board" | "jam.graph" | settings::projects::notes::TAB)).map(|(id, title, ..)| (id.into_owned(), format!("Open {title} tab"))).collect()),
    Command::new("chat.pin.", "", "Chats", super::session_tiles::open).each(super::session_tiles::commands),
    Command::new("chat.load.", "", "Chats", |app, id| {
        let tab = format!("{}{id}", omgui_ui_core::shell::tiles::SESSION_CHAT_PREFIX);
        if !app.shell.tiles.holds(&tab) { return Task::none() }
        super::session_tiles::load(app, id)
    }).hidden(),
    Command::new("theme.", "", "Theme", |app, theme| {
        if !omgui_ui_kit::theme::theme_choices().iter().any(|(key, _)| key == theme) {
            return unknown(app, "theme.", theme);
        }
        update(app, ShellMsg::SetTheme(omgui_settings::app::ThemeRef(theme.to_owned())))
    })
    .each(|_| omgui_ui_kit::theme::theme_choices().into_iter().map(|(key, name)| (key, format!("Theme: {name}"))).collect()),
];

pub const NAVIGATION_COMMANDS: &[Command] = &[
    Command::new("session.next", "Next session", "Commands", |app, _| sidebar::step(app, true)).keys(&[(N(Named::Tab), CTRL)]),
    Command::new("session.previous", "Previous session", "Commands", |app, _| sidebar::step(app, false)).keys(&[(N(Named::Tab), CTRL.union(SHIFT))]),
    Command::new("project.tab.next", "Next project tab", "Commands", |app, _| workspace::step_project_tab(app, true)).keys(&[(N(Named::PageDown), PRIMARY)]),
    Command::new("project.tab.previous", "Previous project tab", "Commands", |app, _| workspace::step_project_tab(app, false)).keys(&[(N(Named::PageUp), PRIMARY)]),
    Command::new("sidebar.search", "Search sessions", "Commands", |app, _| sidebar::focus_search(app)).keys(&[(C('f'), PRIMARY.union(SHIFT))]),
    Command::new("focus.next", "Focus the next field", "Commands", |app, _| settings::models::focus_next(app)).keys(&[(N(Named::Tab), NONE)]),
    Command::new("focus.previous", "Focus the previous field", "Commands", |_, _| operation::focus_previous()).keys(&[(N(Named::Tab), SHIFT)]),
    Command::new("keymap.show", "Help: Keyboard shortcuts", "Commands", |app, _| {
        app.shell.sidebar.machines_open = false;
        update(app, ShellMsg::Palette(palette::Message::OpenShortcuts))
    }).keys(&[(C('/'), PRIMARY)]),
    Command::new("sidebar.tools", "Show tools", "Commands", |app, _| tools::open(app)),
    Command::new("sidebar.peers", "Show peers", "Commands", |app, _| settings::peers::open(app)),
    Command::new("session.goto.", "", "Sessions", |app, n| match n.parse::<usize>() {
        Ok(index) => match sidebar_state::order(app).get(index.wrapping_sub(1)).cloned() {
            Some(session) => sidebar::open_session(app, session),
            None => {
                app.notify(format!("There is no session {n} in the sidebar"));
                Task::none()
            }
        },
        Err(_) => unknown(app, "session.goto.", n),
    })
    .each(|app| {
        let title = |id: &str| app.sessions().summary(id).map_or(id.to_owned(), |s| s.title.clone());
        sidebar_state::order(app).iter().enumerate().map(|(i, id)| ((i + 1).to_string(), format!("Go to session: {}", title(id)))).collect()
    }),
    Command::new("sidebar.pin", "", "Session", |app, _| match app.sessions().active.clone() {
        Some(id) => update(app, ShellMsg::Sidebar(sidebar_state::Msg::TogglePin(id.to_string()))),
        None => {
            app.notify("Open a session to pin it");
            Task::none()
        }
    })
    .each(|app| {
        let pinned = app.sessions().active.as_ref().map(|id| app.shell.sidebar.pins.contains(id.as_str()));
        pinned.map(|pinned| (String::new(), (if pinned { "Unpin session" } else { "Pin session" }).to_owned())).into_iter().collect()
    }),
    Command::new("panel.tab.", "", "Commands", |app, n| {
        let Ok(index) = n.parse::<usize>() else { return unknown(app, "panel.tab.", n) };
        let index = index.wrapping_sub(1);
        let tiles = &mut app.shell.tiles;
        let visible = tiles.dock_tabs();
        let hidden = visible.is_empty();
        let tabs = if hidden { tiles.hidden_dock_tabs() } else { visible };
        let Some(tab) = tabs.get(index).cloned() else {
            app.notify(format!("There is no dock tab {n}"));
            return Task::none();
        };
        if hidden {
            if app.shell.layout_locked {
                app.notify("Unlock the tile layout to show the dock");
                return Task::none();
            }
            tiles.restore_tab(&tab);
        }
        open_tab(app, &tab)
    })
    .hidden(),
];
