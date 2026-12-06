//! The loader glyph that turns on its own: while drawn it schedules its next frame, so no app tick drives it.

use std::f32::consts::TAU;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, renderer, svg};
use iced::{Element, Event, Length, Radians, Rectangle, Size, Theme, mouse, window};

use crate::icons::{Icon, handles, scaled};
use crate::theme::{ColorRole, TextRole, for_theme, tokens};

/// Every spinner turns from the same instant, so spinners on screen stay in step.
static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);

/// `loader-circle` (a custom icon set may replace it) in the `loader` colour, turning
/// `motion.spinner.turns` per `motion.shimmer.cycle` at `motion.frame`; still under Reduce motion.
pub fn spinner(size: TextRole) -> Spinner { Spinner { handle: handles()[Icon::LoaderCircle as usize].clone(), size: scaled(tokens().text(size)) } }

pub struct Spinner {
    handle: svg::Handle,
    size: f32,
}

#[derive(Default)]
struct State {
    angle: f32,
}

/// The angle `elapsed_ms` after the epoch: `turns` per `cycle_ms`.
fn angle(elapsed_ms: u128, cycle_ms: u32, turns: f32) -> f32 {
    let cycle = u128::from(cycle_ms.max(1));
    let progress = (elapsed_ms % cycle) as f32 / cycle as f32;
    TAU * (progress * turns).fract()
}

impl<M, R: svg::Renderer> Widget<M, Theme, R> for Spinner {
    fn tag(&self) -> tree::Tag { tree::Tag::of::<State>() }

    fn state(&self) -> tree::State { tree::State::new(State::default()) }

    fn size(&self) -> Size<Length> { Size::new(Length::Fixed(self.size), Length::Fixed(self.size)) }

    fn layout(&mut self, _tree: &mut Tree, _renderer: &R, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.resolve(self.size, self.size, Size::new(self.size, self.size)))
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, _layout: Layout<'_>, _cursor: mouse::Cursor, _renderer: &R, _clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, M>, _viewport: &Rectangle) {
        let Event::Window(window::Event::RedrawRequested(now)) = event else { return };
        let motion = tokens().motion;
        let state = tree.state.downcast_mut::<State>();
        if crate::motion::reduced() || motion.spinner_turns <= 0.0 {
            state.angle = 0.0;
            return;
        }
        state.angle = angle(now.saturating_duration_since(*EPOCH).as_millis(), motion.shimmer_cycle_ms, motion.spinner_turns);
        shell.request_redraw_at(*now + Duration::from_millis(u64::from(motion.frame_ms.max(1))));
    }

    fn draw(&self, tree: &Tree, renderer: &mut R, theme: &Theme, _style: &renderer::Style, layout: Layout<'_>, _cursor: mouse::Cursor, _viewport: &Rectangle) {
        let bounds = layout.bounds();
        let glyph = svg::Svg::new(self.handle.clone()).color(for_theme(theme).color(ColorRole::Loader)).rotation(Radians(tree.state.downcast_ref::<State>().angle));
        renderer.draw_svg(glyph, bounds, bounds);
    }
}

impl<'a, M: 'a, R: svg::Renderer + 'a> From<Spinner> for Element<'a, M, Theme, R> {
    fn from(spinner: Spinner) -> Self { Element::new(spinner) }
}

#[cfg(test)]
mod tests {
    use super::{angle, spinner};
    use crate::theme::TextRole;
    use std::f32::consts::PI;

    #[test]
    fn turns_per_cycle_set_the_speed() {
        assert!((angle(450, 1800, 2.0) - PI).abs() < 1e-5, "two turns per cycle: a quarter cycle is half a turn");
        assert!((angle(225, 1800, 4.0) - PI).abs() < 1e-5);
        assert!((angle(1800 + 450, 1800, 2.0) - PI).abs() < 1e-5, "wraps every cycle");
        assert_eq!(angle(450, 1800, 0.0), 0.0, "zero turns never spin");
        assert!(angle(5, 0, 2.0).is_finite(), "a zero cycle does not divide by zero");
    }

    /// Two frames a quarter turn apart must differ: the spinner moves without the view being rebuilt.
    #[test]
    fn successive_frames_turn_the_glyph() {
        crate::motion::set_preference(Some(false));
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.png");
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(48.0, 48.0), iced::Element::<()>::from(spinner(TextRole::Title)));
        assert!(ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(&first).unwrap(), "the first frame is recorded");
        std::thread::sleep(std::time::Duration::from_millis(225));
        assert!(!ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(&first).unwrap(), "a later frame is turned");
    }
}
