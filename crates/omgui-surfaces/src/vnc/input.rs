use crate::vnc::keysym::{self, ALT_L, CONTROL_L, SHIFT_L, SUPER_L};
use omgui_util::error::fail;
use omgui_util_api::error::{Errc, Result};
use crate::vnc::proto::Msg;
use omgui_contracts_base::surface::{Input, Modifiers, MouseButton};

const WHEEL_UP: u8 = 1 << 3;
const WHEEL_DOWN: u8 = 1 << 4;
const WHEEL_LEFT: u8 = 1 << 5;
const WHEEL_RIGHT: u8 = 1 << 6;

#[derive(Debug, Default)]
pub(crate) struct InputState {
    buttons: u8,
    x: u16,
    y: u16,
    held: Modifiers,
    scroll_x: f32,
    scroll_y: f32,
}

impl InputState {
    pub fn reset(&mut self) {
        *self = Self {
            x: self.x,
            y: self.y,
            ..Self::default()
        };
    }

    pub fn encode(&mut self, input: &Input, width: u32, height: u32, scroll_step: f32, buf: &mut Vec<u8>) -> Result<()> {
        let wanted = match input {
            Input::MouseButton { modifiers, .. } | Input::Scroll { modifiers, .. } => Some(modifiers),
            Input::Key { key, modifiers, .. } if !keysym::is_modifier(key) => Some(modifiers),
            _ => None,
        };
        let extra = wanted.map_or([None; 4], |m| self.extra(m));
        for &sym in extra.iter().flatten() {
            Msg::Key { down: true, keysym: sym }.write(buf);
        }
        match input {
            Input::MouseMove { x, y } => self.pointer(buf, *x, *y, width, height),
            Input::MouseButton { x, y, button, pressed, .. } => {
                let bit = match button {
                    MouseButton::Left => 1,
                    MouseButton::Middle => 1 << 1,
                    MouseButton::Right => 1 << 2,
                    MouseButton::Back => 1 << 7,
                    MouseButton::Forward => return fail(Errc::Unsupported, "RFB pointer events have no forward button"),
                };
                if *pressed { self.buttons |= bit } else { self.buttons &= !bit }
                self.pointer(buf, *x, *y, width, height);
            }
            Input::Scroll { x, y, dx, dy, .. } => {
                self.pointer(buf, *x, *y, width, height);
                let clicks_y = take_clicks(&mut self.scroll_y, *dy, scroll_step);
                self.wheel(buf, clicks_y, WHEEL_DOWN, WHEEL_UP);
                let clicks_x = take_clicks(&mut self.scroll_x, *dx, scroll_step);
                self.wheel(buf, clicks_x, WHEEL_RIGHT, WHEEL_LEFT);
            }
            Input::Key { key, code, pressed, .. } => {
                let no_key = || omgui_util::error::err(Errc::Unsupported, format!("no X11 keysym for key {key:?}"));
                let sym = keysym::keysym(key, code).ok_or_else(no_key)?;
                let held = &mut self.held;
                match key.as_str() {
                    "Shift" => held.shift = *pressed,
                    "Control" => held.ctrl = *pressed,
                    "Alt" => held.alt = *pressed,
                    "Meta" => held.meta = *pressed,
                    _ => {}
                }
                Msg::Key { down: *pressed, keysym: sym }.write(buf);
            }
            Input::Text { text } => {
                let mut chars = text.chars().peekable();
                while let Some(c) = chars.next() {
                    if c == '\r' && chars.peek() == Some(&'\n') {
                        continue;
                    }
                    let sym = keysym::char_keysym(c).ok_or_else(|| omgui_util::error::err(Errc::Unsupported, format!("no X11 keysym for key {c:?}")))?;
                    Msg::Key { down: true, keysym: sym }.write(buf);
                    Msg::Key { down: false, keysym: sym }.write(buf);
                }
            }
            Input::Resize { .. } => {}
        }
        for &sym in extra.iter().rev().flatten() {
            Msg::Key { down: false, keysym: sym }.write(buf);
        }
        Ok(())
    }

    fn pointer(&mut self, buf: &mut Vec<u8>, x: f32, y: f32, width: u32, height: u32) {
        (self.x, self.y) = (coordinate(x, width), coordinate(y, height));
        Msg::Pointer { mask: self.buttons, x: self.x, y: self.y }.write(buf);
    }

    fn extra(&self, wanted: &Modifiers) -> [Option<u32>; 4] {
        let held = &self.held;
        [
            (wanted.shift && !held.shift).then_some(SHIFT_L),
            (wanted.ctrl && !held.ctrl).then_some(CONTROL_L),
            (wanted.alt && !held.alt).then_some(ALT_L),
            (wanted.meta && !held.meta).then_some(SUPER_L),
        ]
    }

    fn wheel(&self, buf: &mut Vec<u8>, clicks: i32, positive: u8, negative: u8) {
        let bit = if clicks > 0 { positive } else { negative };
        for _ in 0..clicks.unsigned_abs() {
            Msg::Pointer { mask: self.buttons | bit, x: self.x, y: self.y }.write(buf);
            Msg::Pointer { mask: self.buttons, x: self.x, y: self.y }.write(buf);
        }
    }
}

fn coordinate(v: f32, size: u32) -> u16 {
    let max = size.saturating_sub(1).min(u32::from(u16::MAX)) as f32;
    v.clamp(0.0, max) as u16
}

fn take_clicks(acc: &mut f32, delta: f32, step: f32) -> i32 {
    if !delta.is_finite() || step <= 0.0 {
        return 0;
    }
    *acc += delta;
    let clicks = (*acc / step).trunc();
    *acc -= clicks * step;
    clicks as i32
}

#[cfg(test)]
mod tests;

