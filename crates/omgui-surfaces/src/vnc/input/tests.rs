use super::*;

fn ptr(mask: u8, x: u16, y: u16) -> Vec<u8> {
    Msg::Pointer { mask, x, y }.bytes()
}

fn key(down: bool, keysym: u32) -> Vec<u8> {
    Msg::Key { down, keysym }.bytes()
}

#[test]
fn inputs_become_pointer_and_key_events() {
    let none = Modifiers::default();
    let ctrl_shift = Modifiers { ctrl: true, shift: true, ..none };
    let button = |button, pressed, modifiers| Input::MouseButton { x: 10.6, y: 20.2, button, pressed, modifiers };
    let scroll = |dx, dy| Input::Scroll { x: 5.0, y: 6.0, dx, dy, modifiers: none };
    let key_input = |key: &str, code: &str, pressed| Input::Key { key: key.into(), code: code.into(), pressed, modifiers: ctrl_shift };
    let wheel = |held: u8, bits: &[u8]| {
        let clicks = bits.iter().flat_map(|bit| [ptr(held | bit, 5, 6), ptr(held, 5, 6)]);
        [ptr(held, 5, 6)].into_iter().chain(clicks).collect::<Vec<_>>().concat()
    };
    let typed = [0x68, 0xe9, 0x0100_20ac, keysym::RETURN, keysym::TAB].into_iter().flat_map(|s| [key(true, s), key(false, s)]);
    let steps: Vec<(Input, Vec<u8>)> = vec![
        (button(MouseButton::Left, true, none), ptr(1, 10, 20)),
        (button(MouseButton::Right, true, none), ptr(5, 10, 20)),
        (Input::MouseMove { x: 30.0, y: 40.0 }, ptr(5, 30, 40)),
        (button(MouseButton::Left, false, none), ptr(4, 10, 20)),
        (button(MouseButton::Back, true, none), ptr(0x84, 10, 20)),
        (button(MouseButton::Back, false, none), ptr(4, 10, 20)),
        (button(MouseButton::Right, false, none), ptr(0, 10, 20)),
        (Input::MouseMove { x: -5.0, y: 9000.0 }, ptr(0, 0, 599)),
        (Input::MouseMove { x: f32::NAN, y: 599.9 }, ptr(0, 0, 599)),
        (scroll(0.0, 100.0), wheel(0, &[WHEEL_DOWN, WHEEL_DOWN])),
        (scroll(0.0, 20.0), wheel(0, &[WHEEL_DOWN])),
        (scroll(-40.0, -40.0), wheel(0, &[WHEEL_UP, WHEEL_LEFT])),
        (scroll(40.0, 0.0), wheel(0, &[WHEEL_RIGHT])),
        (button(MouseButton::Left, true, ctrl_shift), [key(true, SHIFT_L), key(true, CONTROL_L), ptr(1, 10, 20), key(false, CONTROL_L), key(false, SHIFT_L)].concat()),
        (Input::Scroll { x: 5.0, y: 6.0, dx: 0.0, dy: 40.0, modifiers: none }, wheel(1, &[WHEEL_DOWN])),
        (key_input("Control", "ControlLeft", true), key(true, CONTROL_L)),
        (key_input("A", "KeyA", true), [key(true, SHIFT_L), key(true, 0x41), key(false, SHIFT_L)].concat()),
        (key_input("Control", "ControlLeft", false), key(false, CONTROL_L)),
        (Input::Text { text: "hé€\r\n\t".into() }, typed.collect::<Vec<_>>().concat()),
        (Input::Resize { width: 1, height: 1 }, Vec::new()),
    ];
    let mut state = InputState::default();
    for (n, (input, want)) in steps.into_iter().enumerate() {
        let mut buf = Vec::new();
        state.encode(&input, 800, 600, 40.0, &mut buf).unwrap();
        assert_eq!(buf, want, "step {n}: {input:?}");
    }
    let dead = Input::Key { key: "Dead".into(), code: "Quote".into(), pressed: true, modifiers: none };
    for input in [dead, Input::Text { text: "\u{7}".into() }, button(MouseButton::Forward, true, none)] {
        assert_eq!(state.encode(&input, 10, 10, 40.0, &mut Vec::new()).unwrap_err().code, Errc::Unsupported);
    }
}
