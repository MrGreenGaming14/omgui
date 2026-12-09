use crate::app::tests::TestApp;
use iced::{Point, Size};
use iced::widget::pane_grid::{self, Edge};
use omgui_settings::app::{Axis as LayoutAxis, Layout, Tile};
use omgui_ui_core::app::Message;
use omgui_ui_core::shell::{Msg as ShellMsg, tiles::{Msg as TileMsg, Tiles, drag::{Msg, cancel}}, windows::Msg as WindowMsg};

fn stack(tabs: &[&str], active: usize) -> Tile {
    Tile::Stack { tabs: tabs.iter().map(|&tab| tab.into()).collect(), active }
}

fn split(axis: LayoutAxis, ratio: f32, a: Tile, b: Tile) -> Tile {
    Tile::Split { split: axis, ratio, a: Box::new(a), b: Box::new(b) }
}

fn fixture(main: Tile) -> TestApp {
    let mut test = crate::app::tests::TestApp::test("drag");
    test.app.shell.tiles = Tiles::from_layout(&Layout { main, hidden: vec![], windows: vec![] });
    test
}

fn send(test: &mut TestApp, msgs: impl IntoIterator<Item = Msg>) {
    for msg in msgs { test.send(Message::Shell(ShellMsg::Tiles(TileMsg::Drag(msg)))); }
}

#[test]
fn right_edge_splits_and_closes_empty_source() {
    let mut test = fixture(split(LayoutAxis::Row, 0.7, stack(&["chat"], 0), stack(&["files"], 0)));
    let (from, _) = test.app.shell.tiles.find("files").unwrap();
    let (chat, _) = test.app.shell.tiles.find("chat").unwrap();
    send(&mut test, [Msg::Resized(chat, Size::new(700.0, 400.0)), Msg::TabPress(from, 0), Msg::Pointer(chat, Point::new(630.0, 200.0)), Msg::Release]);
    assert!(test.app.shell.tiles.grid.get(from).is_none());
    assert_eq!(test.app.shell.tiles.to_layout(omgui_ui_core::shell::tiles::is_editor_tab).main, split(LayoutAxis::Row, 0.5, stack(&["chat"], 0), stack(&["files"], 0)));
}

#[test]
fn reorders_in_both_directions() {
    let mut test = fixture(stack(&["diff", "files", "chat"], 0));
    let (pane, _) = test.app.shell.tiles.find("files").unwrap();
    send(&mut test, [Msg::TabPress(pane, 1), Msg::HoverTab(pane, 0), Msg::Release]);
    assert_eq!(test.app.shell.tiles.to_layout(omgui_ui_core::shell::tiles::is_editor_tab).main, stack(&["files", "diff", "chat"], 0));
    // Adjacent forward move: files onto diff (the next tab) lands after it.
    send(&mut test, [Msg::TabPress(pane, 0), Msg::HoverTab(pane, 1), Msg::Release]);
    assert_eq!(test.app.shell.tiles.to_layout(omgui_ui_core::shell::tiles::is_editor_tab).main, stack(&["diff", "files", "chat"], 1));
    // Drop onto the last tab: files onto chat lands at the last index.
    send(&mut test, [Msg::TabPress(pane, 1), Msg::HoverTab(pane, 2), Msg::Release]);
    assert_eq!(test.app.shell.tiles.to_layout(omgui_ui_core::shell::tiles::is_editor_tab).main, stack(&["diff", "chat", "files"], 2));
    // Same-stack center drop appends: drag diff into the body center.
    send(&mut test, [
        Msg::Move(Point::new(0.0, 0.0)),
        Msg::TabPress(pane, 0),
        Msg::Move(Point::new(10.0, 10.0)),
        Msg::Resized(pane, Size::new(700.0, 400.0)),
        Msg::Pointer(pane, Point::new(350.0, 200.0)),
        Msg::Release,
    ]);
    assert_eq!(test.app.shell.tiles.to_layout(omgui_ui_core::shell::tiles::is_editor_tab).main, stack(&["chat", "files", "diff"], 2));
    // below-threshold movement selects even when hover changed
    let mut test = fixture(stack(&["a", "b", "c"], 0));
    let (pane, _) = test.app.shell.tiles.find("a").unwrap();
    send(&mut test, [Msg::Move(Point::new(10.0, 10.0)), Msg::TabPress(pane, 1), Msg::HoverTab(pane, 0), Msg::Move(Point::new(15.0, 10.0)), Msg::Release]);
    assert_eq!(test.app.shell.tiles.to_layout(omgui_ui_core::shell::tiles::is_editor_tab).main, stack(&["a", "b", "c"], 1));
}

#[test]
fn single_tab_cannot_be_dragged() {
    let mut test = fixture(stack(&["chat"], 0));
    let (pane, _) = test.app.shell.tiles.find("chat").unwrap();
    send(&mut test, [Msg::TabPress(pane, 0), Msg::Outside, Msg::Release]);
    assert_eq!(test.app.shell.tiles.to_layout(omgui_ui_core::shell::tiles::is_editor_tab).main, stack(&["chat"], 0));
    assert!(test.app.shell.tiles.windows.is_empty());
}

#[test]
fn whole_pane_moves_to_grid_edge() {
    let mut test = fixture(split(LayoutAxis::Row, 0.7, stack(&["chat"], 0), stack(&["files", "diff"], 0)));
    let (pane, _) = test.app.shell.tiles.find("files").unwrap();
    send(&mut test, [Msg::Grid(pane_grid::DragEvent::Dropped { pane, target: pane_grid::Target::Edge(Edge::Top) })]);
    assert_eq!(test.app.shell.tiles.to_layout(omgui_ui_core::shell::tiles::is_editor_tab).main, split(LayoutAxis::Column, 0.5, stack(&["files", "diff"], 0), stack(&["chat"], 0)));
}

#[test]
fn outside_drop_detaches_and_cancel_preserves_the_stack() {
    let mut test = fixture(stack(&["chat", "files"], 0));
    let (pane, _) = test.app.shell.tiles.find("chat").unwrap();
    let outside = [Msg::Move(Point::new(0.0, 0.0)), Msg::TabPress(pane, 1), Msg::Move(Point::new(6.0, 0.0)), Msg::Outside];
    send(&mut test, outside.clone());
    assert!(cancel(&mut test.app.shell.tiles.drag));
    send(&mut test, [Msg::Release]);
    assert_eq!(test.app.shell.tiles.to_layout(omgui_ui_core::shell::tiles::is_editor_tab).main, stack(&["chat", "files"], 0));
    send(&mut test, outside.into_iter().chain([Msg::Release]));
    assert_eq!(test.app.shell.tiles.to_layout(omgui_ui_core::shell::tiles::is_editor_tab).main, stack(&["chat", "files"], 0));
    assert!(test.app.shell.windows.is_detached("files"));
    test.send(Message::Shell(ShellMsg::Window(WindowMsg::ReattachTab("files".into()))));
    assert_eq!(test.app.shell.tiles.to_layout(omgui_ui_core::shell::tiles::is_editor_tab).main, stack(&["chat", "files"], 1));
    assert!(!test.app.shell.windows.is_detached("files"));
}
