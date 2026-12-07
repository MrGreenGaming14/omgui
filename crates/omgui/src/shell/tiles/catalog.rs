use iced::Task;
use iced::widget::pane_grid::Pane;

use super::{kind_label, kinds};
use crate::shell::{self, button_bars, chat_first, windows};
use omgui_ui_core::app::{App, Message};
use omgui_ui_core::shell::{Msg as ShellMsg, close_overlay, confirming_script, palette, windows::Msg as WindowMsg};
use omgui_ui_kit::icons::Icon;
use omgui_ui_kit::style::Tone;

pub(crate) const REVEAL_COMMAND: &str = "panel.reveal.";

#[derive(Clone, Copy)]
enum Placement {
    Detached,
    Inline { pane: Pane, index: usize, visible: bool },
    Hidden,
    Closed,
}

impl Placement {
    fn of(app: &App, id: &str) -> Self {
        if app.shell.windows.is_detached(id) {
            return Self::Detached;
        }
        let tiles = &app.shell.tiles;
        if let Some((pane, index)) = tiles.find(id) {
            let visible = tiles.grid.maximized().is_none_or(|maximized| maximized == pane)
                && tiles.grid.panes[&pane].active == index;
            return Self::Inline { pane, index, visible };
        }
        if tiles.hidden_stacks().any(|stack| stack.tabs.iter().any(|tab| tab == id)) {
            Self::Hidden
        } else {
            Self::Closed
        }
    }

    fn allowed(self, locked: bool) -> bool {
        !locked || matches!(self, Self::Inline { .. } | Self::Detached)
    }

    fn status(self) -> (&'static str, Tone) {
        match self {
            Self::Detached => ("Detached window", Tone::Accent),
            Self::Inline { visible: true, .. } => ("Visible", Tone::Ok),
            Self::Inline { .. } => ("Open tab", Tone::Muted),
            Self::Hidden => ("Hidden pane", Tone::Muted),
            Self::Closed => ("Not open", Tone::Muted),
        }
    }
}

pub(crate) fn open(app: &mut App) -> Task<Message> {
    if confirming_script(app) { return Task::none() }
    let locked = app.shell.layout_locked;
    let commands = kinds(app).map(|(id, title, icon)| {
        let section = if id.starts_with(button_bars::TILE_PREFIX) {
            "Custom panels"
        } else if id.starts_with("screen.") {
            "Screens"
        } else {
            "Workspace panels"
        };
        let placement = Placement::of(app, &id);
        let (status, tone) = placement.status();
        palette::Command::new(palette::CommandId::new(format!("{REVEAL_COMMAND}{id}")), title, section)
            .panel(icon.unwrap_or(Icon::PanelRight), status, tone)
            .enabled(placement.allowed(locked))
    }).collect();
    let arrange = (!locked).then_some(palette::CommandId::from_static("tile.add"));
    close_overlay(app);
    app.shell.picker = None;
    app.shell.tiles.menu = None;
    super::cancel_drag(app);
    shell::update(app, ShellMsg::Palette(palette::Message::OpenPanels { commands, arrange }))
}

/// Shared by the chooser and activity pins. Prefer the original placement,
/// including a detached window or the saved geometry of a hidden stack.
pub(crate) fn reveal(app: &mut App, id: &str) -> Task<Message> {
    if confirming_script(app) { return Task::none() }
    let placement = Placement::of(app, id);
    let title = kind_label(app, id).map(|(title, _)| title);
    if matches!(placement, Placement::Closed) && title.is_none() {
        app.notify(format!("There is no {id} panel"));
        return Task::none();
    }
    if !placement.allowed(app.shell.layout_locked) {
        app.notify(format!("Unlock the tile layout to open {}", title.unwrap_or(id)));
        return Task::none();
    }

    close_overlay(app);
    app.shell.tiles.menu = None;
    app.shell.picker = None;
    if id == "chat" || app.shell.screen.is_some_and(|screen| id.strip_prefix("screen.") == Some(screen)) {
        app.shell.screen = None;
    }
    match placement {
        Placement::Detached => return windows::update(app, WindowMsg::Show(id.to_owned())),
        Placement::Inline { pane, index, .. } => app.shell.tiles.select(pane, index),
        Placement::Hidden | Placement::Closed => app.shell.tiles.reattach(id),
    }
    if id == "sidebar" && super::compact_picker_available(app) {
        // On the canonical narrow layout the sidebar is presented by this picker.
        app.shell.picker = Some(chat_first::SESSION_PICKER);
    }
    Task::none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::TestApp;
    use omgui_ui_core::shell::tiles::{Msg, Tiles, is_editor_tab};
    use omgui_ui_profiles::profiles::StateAccess as _;
    use omgui_settings::app::{Axis, Bar, Layout, Place, Tile};

    fn stack(tabs: &[&str], active: usize) -> Tile {
        Tile::Stack { tabs: tabs.iter().map(|tab| (*tab).to_owned()).collect(), active }
    }

    fn fixture(main: Tile) -> TestApp {
        let mut test = TestApp::test("panel-catalog");
        test.app.profiles_mut().profile.chat_first = true;
        test.app.shell.tiles = Tiles::from_layout(&Layout { main, hidden: vec![], windows: vec![] });
        test
    }

    fn tile(test: &mut TestApp, msg: Msg) { test.send(Message::Shell(ShellMsg::Tiles(msg))); }

    fn send(test: &mut TestApp, msg: palette::Message) { test.send(Message::Shell(ShellMsg::Palette(msg))); }

    fn search(test: &mut TestApp, query: &str) {
        test.command("panel.catalog");
        send(test, palette::Message::QueryChanged(query.into()));
    }

    fn click(test: &mut TestApp, text: &str) {
        let mut ui = iced_test::simulator(test.app.shell.palette.view());
        ui.click(text).unwrap();
        for msg in ui.into_messages().collect::<Vec<_>>() { send(test, msg); }
    }

    #[test]
    fn custom_panel_opens_by_click_and_reopening_keeps_its_placement() {
        let mut test = fixture(stack(&["files"], 0));
        test.app.profiles_mut().profile.bars.push(Bar { id: "review-tools".into(), place: Place::Tile, buttons: vec![] });
        search(&mut test, "review-tools");
        click(&mut test, "Not open");
        assert_eq!(test.app.shell.tiles.to_layout(is_editor_tab).main, stack(&["files", "bar.review-tools"], 1));
        search(&mut test, "review-tools");
        click(&mut test, "Visible");
        assert_eq!(test.app.shell.tiles.to_layout(is_editor_tab).main, stack(&["files", "bar.review-tools"], 1));
    }

    #[test]
    fn keyboard_selection_restores_hidden_stack_geometry_and_selects_the_requested_tab() {
        let mut test = fixture(Tile::Split {
            split: Axis::Row, ratio: 0.62, a: Box::new(stack(&["chat"], 0)), b: Box::new(stack(&["files", "diff"], 0)),
        });
        let (dock, _) = test.app.shell.tiles.find("files").unwrap();
        tile(&mut test, Msg::HidePane(dock));
        search(&mut test, "diff");
        send(&mut test, palette::Message::Submit);
        let layout = test.app.shell.tiles.to_layout(is_editor_tab);
        assert_eq!(layout.main, Tile::Split {
            split: Axis::Row, ratio: 0.62, a: Box::new(stack(&["chat"], 0)), b: Box::new(stack(&["files", "diff"], 1)),
        });
        assert!(layout.hidden.is_empty());
    }

    #[test]
    fn chat_can_close_and_reopen_without_being_the_host_for_other_panels() {
        let mut test = fixture(stack(&["chat", "files"], 0));
        test.command("tile.close");
        test.command("panel.reveal.terminal");
        assert_eq!(test.app.shell.tiles.to_layout(is_editor_tab).main, stack(&["files", "terminal"], 1));
        search(&mut test, "chat");
        send(&mut test, palette::Message::Submit);
        assert_eq!(test.app.shell.tiles.to_layout(is_editor_tab).main, stack(&["files", "terminal", "chat"], 2));
    }

    #[test]
    fn locked_catalog_keeps_detached_chat_separate_and_refuses_layout_edits() {
        let mut test = fixture(stack(&["chat", "files"], 0));
        test.send(Message::Shell(ShellMsg::Window(WindowMsg::Detach("chat".into()))));
        test.command("tile.close");
        assert!(!test.app.shell.tiles.contains("chat"));
        test.app.shell.set_layout_locked(true);
        let layout = test.app.shell.tiles.to_layout(is_editor_tab);
        search(&mut test, "chat");
        click(&mut test, "Detached window");
        assert!(!test.app.shell.palette.is_open());
        assert!(test.app.shell.windows.is_detached("chat"));
        search(&mut test, "terminal");
        click(&mut test, "Not open");
        send(&mut test, palette::Message::Submit);
        assert!(test.app.shell.palette.is_open());
        test.command("panel.reveal.terminal");
        assert_eq!(test.app.shell.tiles.to_layout(is_editor_tab), layout);
    }

    #[test]
    fn the_catalog_layout_action_can_split_the_focused_pane() {
        let mut test = fixture(stack(&["chat"], 0));
        search(&mut test, "chat");
        click(&mut test, "Add, split, or replace…");
        for button in ["Split down", "Composer"] {
            let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1200.0, 720.0), crate::shell::tiles::view(&test.app));
            ui.click(button).unwrap();
            for msg in ui.into_messages().collect::<Vec<_>>() { test.send(msg); }
        }
        assert_eq!(test.app.shell.tiles.to_layout(is_editor_tab).main, Tile::Split {
            split: Axis::Column, ratio: 0.5, a: Box::new(stack(&["chat"], 0)), b: Box::new(stack(&["composer"], 0)),
        });
    }
}
