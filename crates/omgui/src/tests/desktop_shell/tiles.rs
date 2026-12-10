use crate::app::tests::TestApp;
use iced::{Size, mouse};
use iced::widget::pane_grid::{self, Direction};
use omgui_settings::app::{Axis as LayoutAxis, Layout, Tile};
use omgui_ui_core::app::{App, Message};
use omgui_ui_core::shell::tiles::{Edit, Msg, SIDE_QUESTIONS, Stack, Tiles, drag as drag_state, is_editor_tab};
use omgui_ui_kit::theme::{LayoutRole, SpaceRole as Sp, sp, width};
use omgui_ui_profiles::profiles::StateAccess as _;
use omgui_ui_shell::shell::{self, tiles::{add_tile_id, view}};

fn stack(tabs: &[&str], active: usize) -> Tile {
    Tile::Stack { tabs: tabs.iter().map(|&tab| tab.into()).collect(), active }
}

fn split(axis: LayoutAxis, ratio: f32, a: Tile, b: Tile) -> Tile {
    Tile::Split { split: axis, ratio, a: Box::new(a), b: Box::new(b) }
}

fn fixture(main: Tile) -> TestApp {
    let mut test = TestApp::test("lock");
    test.app.profiles_mut().profile.chat_first = false;
    test.app.shell.tiles = Tiles::from_layout(&Layout { main, hidden: vec![], windows: vec![] });
    test
}

fn tile_message(msg: Msg) -> Message {
    Message::Shell(omgui_ui_core::shell::Msg::Tiles(msg))
}

#[test]
fn lock_blocks_layout_editing_messages_and_stale_gestures() {
    let mut test = fixture(split(LayoutAxis::Row, 0.7, stack(&["chat"], 0), stack(&["files", "diff"], 0)));

    let (files, _) = test.app.shell.tiles.find("files").unwrap();
    let (chat, _) = test.app.shell.tiles.find("chat").unwrap();
    let (_, split) = test.app.shell.tiles.grid.split(pane_grid::Axis::Vertical, chat, Stack { tabs: vec!["agents".into()], active: 0 }).expect("a split");
    let before = test.app.shell.tiles.to_layout(is_editor_tab);
    test.app.shell.layout_locked = true;
    test.send(tile_message(Msg::Close(files, 1)));
    test.send(tile_message(Msg::Menu(files, Some(Direction::Right))));
    test.send(tile_message(Msg::EditMenu(files, Edit::Add)));
    test.send(tile_message(Msg::AddKind(files, "terminal".into())));
    test.send(tile_message(Msg::Maximize(files)));
    test.send(tile_message(Msg::Reset));
    test.send(tile_message(Msg::ToggleDock));
    test.send(tile_message(Msg::Resize(split, 0.3)));
    test.send(tile_message(Msg::ToggleArrange));
    test.send(tile_message(Msg::EditKind(files, Edit::Replace, "terminal".into())));
    test.send(tile_message(Msg::HidePane(files)));
    test.send(tile_message(Msg::MoveTile(chat, Direction::Right)));
    assert!(!test.app.shell.arranging_tiles);
    test.send(tile_message(Msg::Drag(drag_state::Msg::Grid(pane_grid::DragEvent::Dropped {
        pane: files,
        target: pane_grid::Target::Edge(iced::widget::pane_grid::Edge::Top),
    }))));
    assert_eq!(test.app.shell.tiles.to_layout(is_editor_tab), before, "locked layout ignores every edit message");
    assert!(test.app.shell.tiles.menu.is_none(), "locked layout doesn't open the edit menu");
    assert!(test.app.shell.tiles.grid.maximized().is_none(), "locked layout doesn't maximize a pane");
}

#[test]
fn locked_selection_and_focus_still_work() {
    let mut test = fixture(stack(&["chat", "files"], 0));
    test.app.shell.layout_locked = true;
    let (pane, _) = test.app.shell.tiles.find("files").unwrap();
    test.send(tile_message(Msg::Select(pane, 1)));
    assert!(test.app.shell.tiles.rendered("files"), "selecting a tab still works while locked");
    test.send(tile_message(Msg::Focus(pane)));
    assert_eq!(test.app.shell.tiles.focus, Some(pane));
}

#[test]
fn dock_shortcut_restores_the_selected_tab_in_its_saved_pane() {
    use iced::keyboard::{Key, Modifiers};
    let before = split(LayoutAxis::Row, 0.69, stack(&["chat"], 0), stack(&["diff", "files", "terminal"], 0));
    let mut test = fixture(before);
    let primary = test.app.shell.keymap.platform().primary();
    let dock_key = primary | Modifiers::ALT;
    test.key(Key::Character("b".into()), primary);
    let hidden = test.app.shell.tiles.to_layout(is_editor_tab);
    assert!(test.app.shell.tiles.find("files").is_none());
    test.key(Key::Character("4".into()), dock_key);
    assert_eq!(test.app.shell.tiles.to_layout(is_editor_tab), hidden, "invalid index leaves the dock hidden");
    test.app.shell.set_layout_locked(true);
    test.key(Key::Character("2".into()), dock_key);
    assert_eq!(test.app.shell.tiles.to_layout(is_editor_tab), hidden, "locked dock stays hidden");
    test.app.shell.set_layout_locked(false);
    test.key(Key::Character("2".into()), dock_key);
    let after = test.app.shell.tiles.to_layout(is_editor_tab);
    assert_eq!(after.main, split(LayoutAxis::Row, 0.69, stack(&["chat"], 0), stack(&["diff", "files", "terminal"], 1)));
    assert!(after.hidden.is_empty());
}

#[test]
fn locking_hides_single_tile_headers_but_keeps_multi_tab_navigation() {
    let mut test = fixture(split(LayoutAxis::Row, 0.7, stack(&["chat"], 0), stack(&["files", "diff"], 0)));
    fn render(app: &App) -> iced_test::Simulator<'_, Message> {
        iced_test::Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), view(app))
    }
    {
        let mut ui = render(&test.app);
        assert!(ui.find("Chat").is_ok(), "unlocked single-tile header");
    }
    test.app.shell.set_layout_locked(true);
    let messages = {
        let mut ui = render(&test.app);
        assert!(ui.find("Chat").is_err(), "locked single-tile header is gone");
        ui.click("Diff").expect("the multi-tab switcher still accepts clicks");
        ui.into_messages().collect::<Vec<_>>()
    };
    for message in messages { test.send(message); }
    assert!(test.app.shell.tiles.rendered("diff"));
}

#[test]
fn selecting_a_saved_pinned_chat_loads_only_that_journal() {
    use omgui_ui_core::shell::tiles::SESSION_CHAT_PREFIX;
    use omgui_ui_session::sessions::{self, StateAccess as _};
    let mut test = fixture(stack(&["chat"], 0));
    let orchard = test.session("Reopen my orchard conversation.");
    let harbor = test.session("Leave my harbor conversation closed.");
    let active = test.session("Keep my primary conversation.");
    for id in [&orchard, &harbor] {
        let task = sessions::close(&mut test.app, id, false);
        test.run(task);
        test.until("the local journal is unloaded", |app| app.sessions().get(id).is_none());
    }
    let orchard_tab = format!("{SESSION_CHAT_PREFIX}{orchard}");
    let harbor_tab = format!("{SESSION_CHAT_PREFIX}{harbor}");
    let layout = Layout { main: stack(&["chat", &orchard_tab, &harbor_tab], 0), hidden: vec![], windows: vec![] };
    for locked in [false, true] {
        let task = shell::windows::apply_layout(&mut test.app, &layout);
        test.run(task);
        test.app.shell.set_layout_locked(locked);
        assert!(test.app.sessions().get(&orchard).is_none() && test.app.sessions().get(&harbor).is_none());
        fn render(app: &App) -> iced_test::Simulator<'_, Message> {
            iced_test::Simulator::with_size(iced::Settings::default(), Size::new(1280., 800.), view(app))
        }
        let pane = test.app.shell.tiles.find(&orchard_tab).unwrap().0;
        let pill = iced::widget::Id::from(format!("omgui-tiles-pill-{pane:?}-{orchard_tab}"));
        let mut ui = render(&test.app);
        if locked {
            ui.click(pill).unwrap();
            for message in ui.into_messages() { test.send(message); }
        } else {
            // The first frame starts drag tracking. Deliver the release after
            // updating the app, just as the iced event loop does.
            let point = ui.find(pill).unwrap().visible_bounds().unwrap().center();
            ui.point_at(point);
            ui.simulate([iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))]);
            for message in ui.into_messages() { test.send(message); }
            let mut ui = render(&test.app);
            ui.point_at(point);
            ui.simulate([iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))]);
            for message in ui.into_messages() { test.send(message); }
        }
        assert!(test.app.shell.tiles.rendered(&orchard_tab));
        assert!(test.app.sessions().get(&orchard).is_some_and(|s| s.live_harness().is_none()),
            "selection loads the transcript but does not start a harness (locked={locked})");
        assert!(test.app.sessions().get(&harbor).is_none(), "inactive sibling stays unloaded");
        assert!(test.app.sessions().is_active(&active));
        let task = sessions::close(&mut test.app, &orchard, false);
        test.run(task);
        test.until("the reopened session is unloaded", |app| app.sessions().get(&orchard).is_none());
    }
}

fn chat_first(layout: &Layout) -> TestApp {
    let mut test = TestApp::test("chat-first-grid");
    test.app.profiles_mut().profile.chat_first = true;
    test.app.shell.tiles = Tiles::from_layout(layout);
    test
}

#[test]
fn add_tile_button_selects_a_tile_without_arranging() {
    fn render(app: &App, width: f32) -> iced_test::Simulator<'_, Message> {
        iced_test::Simulator::with_size(iced::Settings::default(), Size::new(width, 740.0), shell::view(app))
    }

    let layout = Layout::chat_first();
    for (width, compact) in [(620.0, true), (1200.0, false)] {
        let mut test = chat_first(&layout);
        let (chat, _) = test.app.shell.tiles.find("chat").unwrap();
        let (sidebar, _) = test.app.shell.tiles.find("sidebar").unwrap();
        test.app.shell.tiles.focus_pane(sidebar);
        let add = || iced::widget::Id::from(add_tile_id(chat));

        test.app.shell.set_layout_locked(true);
        assert!(render(&test.app, width).find(add()).is_err(), "layout lock hides Add tile at {width}px");
        test.app.shell.set_layout_locked(false);
        if compact {
            let mut ui = render(&test.app, width);
            assert!(ui.find("Projects").is_err(), "the compact fixture must collapse the sidebar");
            ui.click("Sessions").expect("compact Sessions navigation still works");
            for message in ui.into_messages().collect::<Vec<_>>() { test.send(message); }
        }
        let mut ui = render(&test.app, width);
        assert!(ui.find("Projects").is_ok(), "the sidebar or Sessions picker is visible");
        ui.click(add()).expect("the chat pane has a working Add tile button");
        for message in ui.into_messages().collect::<Vec<_>>() { test.send(message); }
        assert!(!test.app.shell.arranging_tiles);

        let mut ui = render(&test.app, width);
        if compact {
            assert!(test.app.shell.picker.is_none(), "Add tile dismisses the Sessions picker");
        }
        ui.click("Harnesses").expect("the chooser contains a selectable tile");
        for message in ui.into_messages().collect::<Vec<_>>() { test.send(message); }
        assert_eq!(test.app.shell.tiles.find("harnesses"), Some((chat, 1)), "adds to the chat pane, not the previously focused sidebar");
        assert!(test.app.shell.tiles.rendered("harnesses"));
        assert!(!test.app.shell.arranging_tiles);
    }
}

#[test]
fn narrow_chat_only_collapses_the_canonical_sidebar() {
    let layout = Layout::chat_first();
    let mut test = chat_first(&layout);
    fn render(app: &App) -> iced_test::Simulator<'_, Message> {
        iced_test::Simulator::with_size(iced::Settings::default(), Size::new(620.0, 740.0), shell::view(app))
    }
    assert!(render(&test.app).find("Projects").is_err(), "default sidebar is collapsed into Sessions");
    assert!(render(&test.app).find("Sessions").is_ok());
    assert_eq!(test.app.shell.tiles.to_layout(is_editor_tab), layout, "narrow presentation does not edit the layout");
    test.app.profiles_mut().profile.compact_sessions = false;
    assert!(render(&test.app).find("Projects").is_ok(), "the profile can keep its sidebar at narrow widths");
    assert_eq!(test.app.shell.tiles.to_layout(is_editor_tab), layout);
    test.app.profiles_mut().profile.compact_sessions = true;

    let mut custom = layout;
    let Tile::Split { ratio, a, b, .. } = &mut custom.main else { unreachable!() };
    *ratio = 0.65;
    std::mem::swap(a, b);
    test.app.shell.tiles = Tiles::from_layout(&custom);
    assert!(render(&test.app).find("Projects").is_ok(), "custom sidebar is not collapsed");
    assert_eq!(test.app.shell.tiles.to_layout(is_editor_tab), custom);
}

#[test]
fn normal_chat_first_grid_resizes_and_moves_chat_by_its_grip() {
    let layout = Layout { main: split(LayoutAxis::Row, 0.5, stack(&["chat"], 0), stack(&["files"], 0)), hidden: vec![], windows: vec![] };
    let mut test = chat_first(&layout);
    let gesture = |test: &mut TestApp, from, to| {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(1200.0, 720.0), view(&test.app));
        ui.point_at(from);
        ui.simulate([iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))]);
        ui.point_at(to);
        ui.simulate([
            iced::Event::Mouse(mouse::Event::CursorMoved { position: to }),
            iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
        ]);
        for message in ui.into_messages().collect::<Vec<_>>() { test.send(message); }
    };
    gesture(&mut test, iced::Point::new(600.0, 360.0), iced::Point::new(768.0, 360.0));
    let Tile::Split { ratio, .. } = test.app.shell.tiles.to_layout(is_editor_tab).main else { panic!("the split was removed") };
    assert!((0.58..0.70).contains(&ratio), "the split follows the drag in normal mode");
    gesture(&mut test, iced::Point::new(sp(Sp::Xl) / 2.0, width(LayoutRole::TileBarHeight) / 2.0), iced::Point::new(600.0, 4.0));
    assert_eq!(
        test.app.shell.tiles.to_layout(is_editor_tab).main,
        split(LayoutAxis::Column, 0.5, stack(&["chat"], 0), stack(&["files"], 0)),
        "dragging the grip moves the Chat pane without entering Arrange mode",
    );
}

#[test]
fn hiding_single_tab_headers_keeps_tab_switchers_and_arrange_chrome() {
    let layout = Layout { main: split(LayoutAxis::Row, 0.5, stack(&["chat"], 0), stack(&["files", "diff"], 0)), hidden: vec![], windows: vec![] };
    let mut test = chat_first(&layout);
    test.app.profiles_mut().profile.show_single_tab = false;
    fn render(app: &App) -> iced_test::Simulator<'_, Message> {
        iced_test::Simulator::with_size(iced::Settings::default(), Size::new(1200.0, 720.0), view(app))
    }
    assert!(render(&test.app).find("Chat").is_err());
    assert!(render(&test.app).find("Diff").is_ok(), "multiple tabs still have a switcher");
    test.command("layout.arrange.toggle");
    assert!(render(&test.app).find("Chat").is_ok(), "Arrange still exposes the single-tab pane");
}

#[test]
fn side_questions_restore_their_own_geometry_and_not_an_unrelated_dock() {
    let layout = Layout::chat_first();
    let mut test = chat_first(&layout);
    test.command("panel.reveal.btw");
    assert!(test.app.shell.tiles.rendered(SIDE_QUESTIONS));
    assert!(test.app.shell.tiles.chat_first_grid().is_some(), "narrow Sessions picker remains available");
    let pane = test.app.shell.tiles.find(SIDE_QUESTIONS).unwrap().0;
    test.send(tile_message(Msg::HidePane(pane)));
    assert_eq!(test.app.shell.tiles.to_layout(is_editor_tab), layout);

    let chat = test.app.shell.tiles.find("chat").unwrap().0;
    test.app.shell.tiles.add(chat, "files", Some(Direction::Down));
    let files = test.app.shell.tiles.find("files").unwrap().0;
    test.app.shell.tiles.hide_pane(files);
    let before = test.app.shell.tiles.to_layout(is_editor_tab);
    test.command("panel.reveal.btw");
    assert!(test.app.shell.tiles.rendered(SIDE_QUESTIONS));
    assert!(!test.app.shell.tiles.contains("files"), "the unrelated hidden pane stays hidden");
    let pane = test.app.shell.tiles.find(SIDE_QUESTIONS).unwrap().0;
    test.send(tile_message(Msg::HidePane(pane)));
    let restored = test.app.shell.tiles.to_layout(is_editor_tab);
    assert_eq!(restored.main, before.main);
    assert_eq!(restored.hidden.iter().find(|s| s.tabs == ["files"]), before.hidden.iter().find(|s| s.tabs == ["files"]));
}

#[test]
fn keyboard_arrangement_edits_and_restores_the_persisted_grid() {
    let mut test = chat_first(&Layout::chat_first());
    let run = |id: &str| Message::Run(id.to_owned());
    test.send(run("layout.arrange.toggle"));
    test.send(run("tile.arrange.replace.files"));
    test.send(run("tile.arrange.down.usage"));
    test.send(run("tile.arrange.swap.up"));
    test.send(run("tile.arrange.grow"));
    let arranged = test.app.shell.tiles.to_layout(is_editor_tab);
    let expected = split(LayoutAxis::Row, Layout::CHAT_FIRST_NAV_RATIO, stack(&["sidebar"], 0),
        split(LayoutAxis::Column, 0.55, stack(&["usage"], 0), stack(&["files"], 0)));
    assert_eq!(arranged.main, expected);
    test.send(run("tile.arrange.hide"));
    let hidden = test.app.shell.tiles.to_layout(is_editor_tab);
    assert!(!test.app.shell.tiles.rendered("usage"));
    test.app.shell.tiles = Tiles::from_layout(&hidden);
    test.send(run("tile.arrange.restore.usage"));
    assert_eq!(test.app.shell.tiles.to_layout(is_editor_tab).main, expected);
    assert!(test.app.shell.tiles.rendered("usage"));
    assert_eq!(test.app.shell.tiles.to_layout(is_editor_tab).hidden.len(), 1, "the original closed inspector is still available");
}
