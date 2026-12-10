use super::*;
use prost::Message;

#[test]
fn inputs_round_trip_and_unknown_bodies_decode_as_none() {
    let mods = Modifiers { shift: true, ctrl: false, alt: true, meta: true };
    let inputs = [
        Input::MouseMove { x: 1.5, y: 2.25 },
        Input::MouseButton { x: 3.0, y: 4.0, button: MouseButton::Forward, pressed: true, modifiers: mods },
        Input::Scroll { x: 5.0, y: 6.0, dx: -1.0, dy: 120.0, modifiers: mods },
        Input::Key { key: "Enter".into(), code: "Enter".into(), pressed: false, modifiers: mods },
        Input::Text { text: "héllo".into() },
        Input::Resize { width: 800, height: 600 },
    ];
    for (i, input) in inputs.into_iter().enumerate() {
        let event = InputEvent { seq: i as u64 + 1, sent_us: 42, input };
        let bytes = InputMsg::from(event.clone()).encode_to_vec();
        assert_eq!(InputMsg::decode(bytes.as_slice()).unwrap().into_event().unwrap(), event);
    }
    assert!(StreamMessage::decode(&[15 << 3 | 2, 2, 0xAA, 0xBB][..]).unwrap().body.is_none());
}
