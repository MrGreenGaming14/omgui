use super::*;

#[test]
fn new_session_uses_the_full_width_and_drops_its_shortcut_before_its_title() {
    use iced_test::Simulator;
    const HINT: &str = "Ctrl+Shift+N";
    crate::fonts::load_builtin();
    let view = || new_session(Some(HINT.into()), Some("start"));
    let mut wide = Simulator::with_size(iced::Settings::default(), Size::new(250.0, 80.0), view());
    let title = wide.find("New session").unwrap().bounds();
    let hint = wide.find(HINT).unwrap().bounds();
    assert!(title.x + title.width <= hint.x);
    wide.point_at((248.0, title.center_y()));
    wide.simulate(iced_test::simulator::click());
    assert_eq!(wide.into_messages().collect::<Vec<_>>(), ["start"]);

    let mut narrow = Simulator::with_size(iced::Settings::default(), Size::new(138.0, 80.0), view());
    assert!(narrow.find("New session").is_ok());
    assert!(narrow.find(HINT).is_err());
}

#[test]
fn both_cut_corners_clear_the_text_column_without_changing_vertical_padding() {
    let pad = Padding { top: 3.0, bottom: 8.0, left: 4.0, right: 4.0 };
    let cut = Corners { top_left: 14.0, bottom_left: 15.0, top_right: 0.0, bottom_right: 10.0 };
    assert_eq!(clear_cut(pad, cut, 9.0), Padding { left: 6.0, ..pad });
    assert_eq!(clear_cut(pad, cut, 15.0), Padding { left: 11.0, ..pad });
}

#[test]
fn tracked_chamfer_keeps_its_rectangular_hit_target_separate_from_close() {
    use super::super::{Tab, tab_strip_tracked};
    use iced::widget::button;
    crate::fonts::load_builtin();
    let mut theme = (*tokens()).clone();
    let recipe = "[style.tile.tab.selected]\ncut.bottom_right = 12\n".parse::<toml::Table>().unwrap();
    assert!(theme.apply_table(&recipe).is_empty());
    crate::theme::set_active(theme);
    let id = "chamfer-test-pill";
    let tab = Tab { label: "Chat", icon: None, active: true, on: "select", id: Some(id.into()),
        trailing: Some(button("Close tile").on_press("close").into()) };
    let strip = tab_strip_tracked([tab], |_| "drag", |_| "enter", |_| "leave", None, false);
    let mut ui = iced_test::Simulator::new(strip);
    ui.click("Close tile").unwrap();
    let bounds = ui.find(Id::new(id)).unwrap().visible_bounds().unwrap();
    ui.point_at((bounds.x + bounds.width - 1.0, bounds.y + bounds.height - 1.0));
    ui.simulate(iced_test::simulator::click());
    let actions: Vec<_> = ui.into_messages().filter(|m| *m != "enter" && *m != "leave").collect();
    assert_eq!(actions, ["close", "drag"]);
}

#[test]
fn keyboard_activation_does_not_start_a_tab_drag() {
    use iced::advanced::{clipboard, renderer::Headless, widget::operation::focusable};
    use iced_test::runtime::{UserInterface, user_interface::Cache};
    use iced_test::simulator::{press_key, release_key, tap_key};
    crate::fonts::load_builtin();
    let mut renderer = iced_test::futures::futures::executor::block_on(<Renderer as Headless>::new(crate::fonts::DEFAULT, iced::Pixels(14.0), None)).unwrap();
    let id = Id::new("keyboard-tab");
    let pill = MeasuredButton::new(plain("Chat", T::Label).into(), ButtonKind::TileTab { active: true }, Padding::from(4.0), Some("select"))
        .id(Some(id.clone())).track(Some(Track { press: "drag", enter: "enter", leave: "leave" }));
    let mut ui = UserInterface::build(Element::new(pill), Size::new(200.0, 80.0), Cache::default(), &mut renderer);
    let mut messages = Vec::new();
    ui.operate(&renderer, &mut focusable::focus(id));
    let enter = Key::Named(Named::Enter);
    let space = Key::Named(Named::Space);
    let events = tap_key(enter, None).chain(tap_key(space.clone(), None)).chain([press_key(space.clone(), None)]).collect::<Vec<_>>();
    let _ = ui.update(&events, mouse::Cursor::Unavailable, &mut renderer, &mut clipboard::Null, &mut messages);
    assert_eq!(messages, ["select", "select"]);
    ui.operate(&renderer, &mut focusable::unfocus());
    let _ = ui.update(&[release_key(space)], mouse::Cursor::Unavailable, &mut renderer, &mut clipboard::Null, &mut messages);
    assert_eq!(messages, ["select", "select"]);
}
