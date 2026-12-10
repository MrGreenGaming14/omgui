use super::*;
use key::{Code, Named};
use keyboard::Modifiers as M;

#[test]
fn panel_points_map_through_bars_and_scale() {
    let p = |x, y| Point::new(x, y);
    let cases = [
        ((800, 600), (1000.0, 300.0), 0.5, p(300.0, 0.0), Some(p(0.0, 0.0))),
        ((800, 600), (1000.0, 300.0), 0.5, p(500.0, 150.0), Some(p(400.0, 300.0))),
        ((800, 600), (1000.0, 300.0), 0.5, p(299.0, 150.0), None),
        ((100, 50), (400.0, 600.0), 4.0, p(40.0, 240.0), Some(p(10.0, 10.0))),
        ((100, 50), (400.0, 600.0), 4.0, p(40.0, 100.0), None),
    ];
    for ((w, h), (pw, ph), scale, at, want) in cases {
        let placed = fit(w, h, Size::new(pw, ph)).unwrap();
        assert_eq!((placed.scale, placed.to_surface(at)), (scale, want), "{at:?} on {w}x{h} in {pw}x{ph}");
    }
}

#[test]
fn keys_map_to_text_or_w3c_keys() {
    let ch = |c: &str| Key::Character(c.into());
    let typed = |t: &str| Some(Input::Text { text: t.into() });
    let w3c = |key: &str, code: &str, pressed, ctrl| Some(Input::Key { key: key.into(), code: code.into(), pressed, modifiers: Modifiers { ctrl, ..Modifiers::default() } });
    let event = |key: Key, code, text: Option<&str>, modifiers, pressed| {
        let (modified_key, physical_key, location) = (key.clone(), key::Physical::Code(code), keyboard::Location::Standard);
        KeyInput::from_event(&if pressed {
            keyboard::Event::KeyPressed { key, modified_key, physical_key, location, modifiers, text: text.map(Into::into), repeat: false }
        } else { keyboard::Event::KeyReleased { key, modified_key, physical_key, location, modifiers } })
        .unwrap()
    };
    let mut held = Vec::new();
    let cases = [
        (ch("A"), Code::KeyA, Some("A"), M::SHIFT, true, typed("A")),
        (ch("A"), Code::KeyA, None, M::empty(), false, None),
        (Key::Named(Named::Enter), Code::Enter, Some("\r"), M::empty(), true, w3c("Enter", "Enter", true, false)),
        (ch("c"), Code::KeyC, Some("c"), M::CTRL, true, w3c("c", "KeyC", true, true)),
        (ch("c"), Code::KeyC, None, M::empty(), false, w3c("c", "KeyC", false, false)),
        (Key::Named(Named::ArrowLeft), Code::ArrowLeft, None, M::empty(), false, None),
    ];
    for (key, code, typed, modifiers, pressed, sent) in cases {
        assert_eq!(event(key.clone(), code, typed, modifiers, pressed).to_input(&mut held), sent, "{key:?} pressed {pressed}");
    }
}
