//! Pixel surfaces: frames decoded onto a retained framebuffer (H.264 with `remote-video`, then stills), the picture
//! fitted to the panel, pointer, wheel and keys turned into the surface contract's W3C input, input to pixels latency,
//! and the cursor overlay.

use super::tab::{Message, PixelMode, PointerInput};
use crate::kit::theme::{AlphaRole, ColorRole as C, SpaceRole, for_theme};
use bytes::{Bytes, BytesMut};
use iced::keyboard::{self, Key, key};
use iced::widget::canvas::{self, Action, Event, Path, Stroke};
use iced::widget::image::Handle;
use iced::{Point, Rectangle, Renderer, Size, Theme, mouse};
use loa_contracts::surface::{Encoding, Frame, Input, Modifiers, MouseButton};
use loa_surfaces::pixels::{self, STILL_ENCODINGS};
use loa_util::error::Result;
use std::collections::VecDeque;

/// Pixels one wheel line scrolls.
const LINE_PX: f32 = 40.0;
/// Latency over this p95 shows as a warning; samples kept; inputs awaiting a frame.
const BUDGET_US: u64 = 50_000;
const WINDOW: usize = 100;
const MAX_PENDING: usize = 4096;
/// A full surface RGBA picture. Showing it hands the pixels to iced without copying; the next update takes them
/// back, copying only when the renderer still holds the shown picture.
#[derive(Debug)]
pub struct Framebuffer { pub width: u32, pub height: u32, owned: Option<BytesMut>, shown: Bytes }

impl Framebuffer {
    pub fn new(width: u32, height: u32) -> Option<Self> {
        let len = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
        Some(Self { width, height, owned: Some(BytesMut::zeroed(len)), shown: Bytes::new() })
    }

    pub fn pixels_mut(&mut self) -> &mut [u8] {
        let shown = std::mem::take(&mut self.shown);
        self.owned.get_or_insert_with(|| shown.try_into_mut().unwrap_or_else(|still_shown| BytesMut::from(&still_shown[..])))
    }

    pub fn handle(&mut self) -> Handle {
        if let Some(owned) = self.owned.take() { self.shown = owned.freeze() }
        Handle::from_rgba(self.width, self.height, self.shown.clone())
    }
}

/// One pixel tab's H.264 references, created only if the source sends video.
#[derive(Default)]
pub struct Decoder {
    #[cfg(feature = "remote-video")]
    h264: Option<Box<loa_surfaces::proto::video::decode::VideoDecoder>>,
}

pub const ACCEPTED: &[Encoding] = &[
    #[cfg(feature = "remote-video")]
    Encoding::H264,
    STILL_ENCODINGS[0], STILL_ENCODINGS[1], STILL_ENCODINGS[2],
];

impl Decoder {
    pub fn apply(&mut self, frame: &Frame, fb: &mut Framebuffer) -> Result<bool> {
        #[cfg(feature = "remote-video")]
        if frame.encoding == Encoding::H264 { return self.h264.get_or_insert_with(Box::default).decode(frame, fb.pixels_mut()) }
        let (width, height) = (fb.width, fb.height);
        pixels::apply_still(fb.pixels_mut(), width, height, frame).map(|()| true)
    }

    pub fn reset(&mut self) {
        #[cfg(feature = "remote-video")]
        if let Some(decoder) = &mut self.h264 { decoder.reset() }
    }
}

/// Whether frames of `encoding` reference earlier ones, so a lost frame needs a keyframe.
pub fn is_video(encoding: Encoding) -> bool { matches!(encoding, Encoding::H264 | Encoding::Hevc) }

pub fn encoding_name(encoding: Encoding) -> &'static str {
    match encoding { Encoding::Rgba => "RGBA", Encoding::Jpeg => "JPEG", Encoding::Png => "PNG", Encoding::H264 => "H.264", Encoding::Hevc => "HEVC" }
}

/// Where a surface sits inside a panel: scaled to fit with its aspect ratio kept and centred (letterboxing).
/// `rect` is the drawn picture in panel coordinates, `scale` panel pixels per surface pixel.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Placement { rect: Rectangle, scale: f32, surface: Size }
pub fn fit(width: u32, height: u32, panel: Size) -> Option<Placement> {
    let surface = Size::new(width as f32, height as f32);
    if surface.width <= 0.0 || surface.height <= 0.0 || panel.width <= 0.0 || panel.height <= 0.0 { return None }
    let scale = (panel.width / surface.width).min(panel.height / surface.height);
    let drawn = Size::new(surface.width * scale, surface.height * scale);
    let origin = Point::new((panel.width - drawn.width) / 2.0, (panel.height - drawn.height) / 2.0);
    Some(Placement { rect: Rectangle::new(origin, drawn), scale, surface })
}

impl Placement {
    pub fn to_surface(&self, at: Point) -> Option<Point> {
        let p = self.unclamped(at);
        (p.x >= 0.0 && p.y >= 0.0 && p.x < self.surface.width && p.y < self.surface.height).then_some(p)
    }

    /// Pinned to the surface edge, for drags that leave the picture with a button held.
    pub fn to_surface_clamped(&self, at: Point) -> Point {
        let p = self.unclamped(at);
        Point::new(p.x.clamp(0.0, self.surface.width.next_down()), p.y.clamp(0.0, self.surface.height.next_down()))
    }

    pub fn to_surface_len(&self, len: f32) -> f32 { len / self.scale }

    fn unclamped(&self, at: Point) -> Point { Point::new((at.x - self.rect.x) / self.scale, (at.y - self.rect.y) / self.scale) }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Reading { pub median_us: u64, pub p95_us: u64, pub warning: bool }
/// Input to pixels latency on the viewer's clock: each input's send time (`pending`, in send order) is paired with
/// the first shown frame whose `input_seq` covers it, over a rolling window of samples.
#[derive(Debug, Default)]
pub struct LatencyMeter { pending: VecDeque<(u64, u64)>, samples: VecDeque<u64>, sorted: Vec<u64>, reading: Option<Reading> }

impl LatencyMeter {
    pub fn input_sent(&mut self, seq: u64, sent_us: u64) {
        if self.pending.len() == MAX_PENDING { self.pending.pop_front(); }
        self.pending.push_back((seq, sent_us));
    }

    /// Records a frame shown at `now_us` that includes every input up to `input_seq`; each covered input is a sample.
    pub fn frame_shown(&mut self, input_seq: u64, now_us: u64) {
        let before = self.pending.len();
        while let Some(&(_, sent_us)) = self.pending.front().filter(|(seq, _)| *seq <= input_seq) {
            self.pending.pop_front();
            if self.samples.len() == WINDOW { self.samples.pop_front(); }
            self.samples.push_back(now_us.saturating_sub(sent_us));
        }
        if self.pending.len() != before {
            self.sorted.clear();
            self.sorted.extend(&self.samples);
            self.sorted.sort_unstable();
            // Nearest rank percentiles.
            let at = |percent: usize| self.sorted[(self.sorted.len() * percent).div_ceil(100).max(1) - 1];
            let (median_us, p95_us) = (at(50), at(95));
            self.reading = Some(Reading { median_us, p95_us, warning: p95_us > BUDGET_US });
        }
    }

    pub fn reading(&self) -> Option<Reading> { self.reading }
}

/// A key press or release in W3C terms (`KeyboardEvent.key` and `.code`), with the text a press produced.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyInput { pub key: String, pub code: String, pub pressed: bool, pub modifiers: Modifiers, pub text: Option<String> }

impl KeyInput {
    /// `None` for modifier changes.
    pub fn from_event(event: &keyboard::Event) -> Option<Self> {
        let (modified_key, physical_key, modifiers, text, pressed) = match event {
            keyboard::Event::KeyPressed { modified_key, physical_key, modifiers, text, .. } => (modified_key, physical_key, modifiers, text.as_ref().map(|t| t.to_string()), true),
            keyboard::Event::KeyReleased { modified_key, physical_key, modifiers, .. } => (modified_key, physical_key, modifiers, None, false),
            keyboard::Event::ModifiersChanged(_) => return None,
        };
        Some(Self { key: key_value(modified_key), code: code_value(physical_key), pressed, modifiers: convert_modifiers(*modifiers), text })
    }

    /// What to send for this key. `held` holds the codes whose press went out as [`Input::Key`].
    ///
    /// Typing goes as committed [`Input::Text`] and its release is dropped, so the server sees each character once.
    /// Keys that type nothing (arrows, Enter, chords with Ctrl, Alt or Meta) go as [`Input::Key`], and their releases
    /// follow even when the modifier was let go first.
    pub fn to_input(&self, held: &mut Vec<String>) -> Option<Input> {
        if self.pressed {
            let chord = self.modifiers.ctrl || self.modifiers.alt || self.modifiers.meta;
            if let Some(text) = self.text.as_ref().filter(|t| !chord && !t.is_empty() && !t.chars().any(char::is_control)) { return Some(Input::Text { text: text.clone() }); }
            if !held.contains(&self.code) { held.push(self.code.clone()) }
        } else {
            let i = held.iter().position(|code| *code == self.code)?;
            held.swap_remove(i);
        }
        Some(Input::Key { key: self.key.clone(), code: self.code.clone(), pressed: self.pressed, modifiers: self.modifiers })
    }
}

/// iced's named keys and codes carry the W3C names except these.
fn key_value(key: &Key) -> String {
    match key {
        Key::Character(c) => c.to_string(),
        Key::Named(key::Named::Space) => " ".to_owned(),
        Key::Named(key::Named::Super) => "Meta".to_owned(),
        Key::Named(named) => format!("{named:?}"),
        Key::Unidentified => "Unidentified".to_owned(),
    }
}

fn code_value(physical: &key::Physical) -> String {
    match physical {
        key::Physical::Code(key::Code::SuperLeft) => "MetaLeft".to_owned(),
        key::Physical::Code(key::Code::SuperRight) => "MetaRight".to_owned(),
        key::Physical::Code(code) => format!("{code:?}"),
        key::Physical::Unidentified(_) => "Unidentified".to_owned(),
    }
}

fn convert_modifiers(m: keyboard::Modifiers) -> Modifiers { Modifiers { shift: m.shift(), ctrl: m.control(), alt: m.alt(), meta: m.logo() } }

fn convert_button(button: mouse::Button) -> Option<MouseButton> {
    use mouse::Button as B;
    Some(match button { B::Left => MouseButton::Left, B::Right => MouseButton::Right, B::Middle => MouseButton::Middle, B::Back => MouseButton::Back, B::Forward => MouseButton::Forward, B::Other(_) => return None })
}

/// A [`PixelMode`] as a canvas program: the cursor overlay, and iced input in panel coordinates.
pub(crate) struct Viewer<'a>(pub &'a PixelMode);
/// Whether the pointer is inside, and the buttons pressed inside and not yet released.
#[derive(Debug, Default)]
pub(crate) struct Tracking { inside: bool, dragging: u32 }

impl canvas::Program<Message> for Viewer<'_> {
    type State = Tracking;

    fn update(&self, tracking: &mut Tracking, event: &Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<Action<Message>> {
        let panel = bounds.size();
        let pointer = |input| Action::publish(Message::Pointer { panel, input });
        match event {
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                let over = cursor.is_over(bounds);
                let was_inside = std::mem::replace(&mut tracking.inside, over);
                if over || tracking.dragging > 0 { Some(pointer(PointerInput::Moved(Point::new(position.x - bounds.x, position.y - bounds.y)))) } else {
                    was_inside.then(|| pointer(PointerInput::Left))
                }
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                let was_inside = std::mem::take(&mut tracking.inside);
                (was_inside && tracking.dragging == 0).then(|| pointer(PointerInput::Left))
            }
            Event::Mouse(mouse::Event::ButtonPressed(button)) => {
                let button = convert_button(*button)?;
                match cursor.position_in(bounds) {
                    Some(at) => {
                        tracking.dragging += 1;
                        Some(pointer(PointerInput::Button { at, button, pressed: true }).and_capture())
                    }
                    None => self.0.focused.then(|| Action::publish(Message::Blur)),
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(button)) => {
                let button = convert_button(*button)?;
                tracking.dragging = tracking.dragging.checked_sub(1)?;
                let at = cursor.position()?;
                Some(pointer(PointerInput::Button { at: Point::new(at.x - bounds.x, at.y - bounds.y), button, pressed: false }).and_capture())
            }
            // Positive `dy` scrolls the content down, as the contract wants; iced reports wheel up as positive.
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                let at = cursor.position_in(bounds)?;
                let (dx, dy) = match *delta {
                    mouse::ScrollDelta::Lines { x, y } => (-x * LINE_PX, -y * LINE_PX),
                    mouse::ScrollDelta::Pixels { x, y } => (-x, -y),
                };
                Some(pointer(PointerInput::Scroll { at, dx, dy }).and_capture())
            }
            Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => Some(Action::publish(Message::Modifiers(convert_modifiers(*modifiers)))),
            Event::Keyboard(key) if self.0.focused => KeyInput::from_event(key).map(|key| Action::publish(Message::Key(key)).and_capture()),
            Event::Window(_) if panel != self.0.panel => Some(Action::publish(Message::Panel(panel))),
            _ => None,
        }
    }

    fn draw(&self, _: &Tracking, renderer: &Renderer, theme: &Theme, bounds: Rectangle, _: mouse::Cursor) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        if let Some(local) = self.0.cursor.filter(|c| c.on_surface.is_some()) {
            // A ring the size of the medium space around the tip, filled while a button is held.
            let t = for_theme(theme);
            let (ring_color, line) = (t.color(C::CursorRing), t.space(SpaceRole::Xs) / 2.0);
            let ring = Path::circle(local.at, t.space(SpaceRole::M));
            if local.pressed { frame.fill(&ring, ring_color.scale_alpha(t.alpha(AlphaRole::Tint))) }
            frame.stroke(&ring, Stroke::default().with_width(line).with_color(ring_color.scale_alpha(t.alpha(AlphaRole::Muted))));
            const OUTLINE: [(f32, f32); 6] = [(0.0, 16.0), (4.5, 12.0), (7.5, 18.5), (10.0, 17.5), (7.0, 11.0), (12.0, 11.0)];
            let tip = local.at;
            let arrow = Path::new(|b| {
                b.move_to(tip);
                OUTLINE.iter().for_each(|(x, y)| b.line_to(Point::new(tip.x + x, tip.y + y)));
                b.close();
            });
            frame.fill(&arrow, t.color(C::Text));
            frame.stroke(&arrow, Stroke::default().with_width(line / 2.0).with_color(t.color(C::Ground)));
        }
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(&self, _: &Tracking, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        // The cursor is drawn by `draw`; the system one would double it.
        let drawn = self.0.cursor.is_some_and(|c| c.on_surface.is_some());
        if drawn && cursor.is_over(bounds) { mouse::Interaction::Hidden } else { mouse::Interaction::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use key::{Code, Named};
    use keyboard::Modifiers as M;

    #[test]
    fn panel_points_map_through_bars_and_scale() {
        let p = |x, y| Point::new(x, y);
        // (surface, panel, scale, panel point, surface point): bars left and right at half size, then top and bottom upscaled.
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
        let text = |t: &str| Some(Input::Text { text: t.into() });
        let w3c = |key: &str, code: &str, pressed, ctrl| Some(Input::Key { key: key.into(), code: code.into(), pressed, modifiers: Modifiers { ctrl, ..Modifiers::default() } });
        let event = |key: Key, code, text: Option<&str>, modifiers, pressed| {
            let (modified_key, physical_key, location) = (key.clone(), key::Physical::Code(code), keyboard::Location::Standard);
            KeyInput::from_event(&if pressed {
                keyboard::Event::KeyPressed { key, modified_key, physical_key, location, modifiers, text: text.map(Into::into), repeat: false }
            } else { keyboard::Event::KeyReleased { key, modified_key, physical_key, location, modifiers } })
            .unwrap()
        };
        let mut held = Vec::new();
        // (key, code, text, modifiers, pressed, sent), applied in order to one held set.
        let cases = [
            (ch("A"), Code::KeyA, Some("A"), M::SHIFT, true, text("A")),
            (ch("A"), Code::KeyA, None, M::empty(), false, None),
            (Key::Named(Named::Enter), Code::Enter, Some("\r"), M::empty(), true, w3c("Enter", "Enter", true, false)),
            (ch("c"), Code::KeyC, Some("c"), M::CTRL, true, w3c("c", "KeyC", true, true)),
            // Ctrl is up by the time C is released: the release still goes out.
            (ch("c"), Code::KeyC, None, M::empty(), false, w3c("c", "KeyC", false, false)),
            (Key::Named(Named::ArrowLeft), Code::ArrowLeft, None, M::empty(), false, None),
        ];
        for (key, code, typed, modifiers, pressed, sent) in cases {
            assert_eq!(event(key.clone(), code, typed, modifiers, pressed).to_input(&mut held), sent, "{key:?} pressed {pressed}");
        }
    }
}
