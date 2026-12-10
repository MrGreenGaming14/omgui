use super::*;

#[test]
fn mouse_events_count_clicks_carry_held_buttons_and_modifiers() {
    let mut mapper = InputMapper::default();
    let t0 = Instant::now();
    let mut mouse = |input: Input, at: Duration| match mapper.map(&input, t0 + at) {
        Some(Command::Mouse(p)) => (p.r#type, p.button, p.buttons, p.click_count, p.modifiers),
        other => panic!("{other:?}"),
    };
    let none = Modifiers::default();
    let left = |x, pressed| Input::MouseButton { x, y: 10.0, button: MouseButton::Left, pressed, modifiers: none };
    let ms = Duration::from_millis;
    let (press, release, moved) =
        (DispatchMouseEventType::MousePressed, DispatchMouseEventType::MouseReleased, DispatchMouseEventType::MouseMoved);
    let l = Some(CdpButton::Left);
    let steps = [
        (left(10.0, true), ms(0), (press.clone(), l.clone(), Some(1), Some(1), Some(0))),
        (Input::MouseMove { x: 50.0, y: 60.0 }, ms(0), (moved.clone(), l.clone(), Some(1), None, None)),
        (left(10.0, false), ms(0), (release.clone(), l.clone(), Some(0), Some(1), Some(0))),
        (Input::MouseMove { x: 51.0, y: 60.0 }, ms(0), (moved, Some(CdpButton::None), Some(0), None, None)),
        (left(11.0, true), ms(120), (press.clone(), l.clone(), Some(1), Some(2), Some(0))),
        (left(11.0, false), ms(120), (release.clone(), l.clone(), Some(0), Some(2), Some(0))),
        (left(11.0, true), ms(1020), (press.clone(), l.clone(), Some(1), Some(1), Some(0))),
        (left(11.0, false), ms(1020), (release, l.clone(), Some(0), Some(1), Some(0))),
        (left(80.0, true), ms(1030), (press, l, Some(1), Some(1), Some(0))),
    ];
    for (n, (input, at, want)) in steps.into_iter().enumerate() {
        assert_eq!(mouse(input, at), want, "step {n}");
    }
    let modifiers = Modifiers { ctrl: true, shift: true, ..none };
    let input = Input::Scroll { x: 5.0, y: 6.0, dx: -3.0, dy: 120.0, modifiers };
    let Some(Command::Mouse(wheel)) = mapper.map(&input, t0) else { panic!() };
    assert_eq!((wheel.r#type, wheel.delta_x, wheel.delta_y, wheel.modifiers), (DispatchMouseEventType::MouseWheel, Some(-3.0), Some(120.0), Some(2 | 8)));
    assert_eq!(mapper.map(&Input::Text { text: String::new() }, t0), None);
    let resize = mapper.map(&Input::Resize { width: 0, height: 100_000 }, t0);
    assert_eq!(resize, Some(Command::Resize { width: 1, height: MAX_EDGE }));
}

#[test]
fn keys_get_virtual_key_codes_and_only_control_keys_carry_text() {
    let none = Modifiers::default();
    let ctrl = Modifiers { ctrl: true, ..none };
    let shift = Modifiers { shift: true, ..none };
    let (raw, down, up) = (DispatchKeyEventType::RawKeyDown, DispatchKeyEventType::KeyDown, DispatchKeyEventType::KeyUp);
    let cases = [
        (("Backspace", "Backspace", true, none), (raw.clone(), Some(8), None, Some(0))),
        (("Enter", "Enter", true, none), (down, Some(13), Some("\r"), Some(0))),
        (("Enter", "Enter", false, none), (up, Some(13), None, Some(0))),
        (("a", "KeyA", true, ctrl), (raw.clone(), Some(65), None, Some(2))),
        (("!", "Digit1", true, shift), (raw, Some(49), None, Some(8))),
    ];
    for ((key, code, pressed, modifiers), want) in cases {
        let e = key_event(key, code, pressed, modifiers);
        assert_eq!((e.r#type, e.windows_virtual_key_code, e.text.as_deref(), e.modifiers), want, "{key}");
    }
}
