use crate::app::tests::TestApp;
use omgui_settings::app::{Axis, Bar, Layout, Place, Tile};
use omgui_ui_core::app::Message;
use omgui_ui_core::shell::{Msg as ShellMsg, palette, tiles::{Msg, Tiles, is_editor_tab}, windows::Msg as WindowMsg};
use omgui_ui_profiles::profiles::StateAccess as _;
use omgui_ui_shell::shell::tiles;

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
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1200.0, 720.0), tiles::view(&test.app));
        ui.click(button).unwrap();
        for msg in ui.into_messages().collect::<Vec<_>>() { test.send(msg); }
    }
    assert_eq!(test.app.shell.tiles.to_layout(is_editor_tab).main, Tile::Split {
        split: Axis::Column, ratio: 0.5, a: Box::new(stack(&["chat"], 0)), b: Box::new(stack(&["composer"], 0)),
    });
}
