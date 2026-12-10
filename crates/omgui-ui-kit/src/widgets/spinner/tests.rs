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
