use super::*;
use omgui_ui_kit::theme::{Variant, builtin_tokens, set_active};

fn with_motion(change: impl FnOnce(&mut omgui_ui_kit::theme::MotionSpec)) {
    let mut set = (*builtin_tokens(Variant::Dark)).clone();
    change(&mut set.motion);
    set_active(set);
}

#[test]
fn no_motion_keys_keep_todays_timing() {
    assert_eq!(every_step(), Duration::from_millis(32));
    assert_eq!(frame(), Duration::from_millis(90));
    assert_eq!((phase_at(0), phase_at(900), phase_at(1799), phase_at(1800)), (0, 28, 55, 0));
}

#[test]
fn a_longer_cycle_halves_the_sweep_speed() {
    with_motion(|m| m.shimmer_cycle_ms = 3600);
    assert_eq!(phase_at(1800), 28, "half the cycle is half the phases");
    assert_eq!(every_step(), Duration::from_millis(64));
    with_motion(|m| m.frame_ms = 200);
    assert_eq!(frame(), Duration::from_millis(200));
}

#[test]
fn band_comes_from_the_tokens() {
    let palette = [Color::BLACK, Color::from_rgb(0.5, 0.5, 0.5), Color::WHITE]; // lint:allow
    let peak_graphemes = |band: f32| sweep("abcdefghijklmnop", 0.5, band, palette, false).iter().filter(|(_, c)| *c == Color::WHITE).map(|(r, _)| r.len()).sum::<usize>(); // lint:allow
    assert!(peak_graphemes(6.0) > peak_graphemes(1.5), "a wider band lights more graphemes");
}

#[test]
fn reduced_motion_draws_the_peak_colour_without_a_sweep() {
    let palette = [Color::BLACK, Color::from_rgb(0.5, 0.5, 0.5), Color::WHITE]; // lint:allow
    assert_eq!(sweep("Working…", 0.5, 3.0, palette, true), vec![(0.."Working…".len(), Color::WHITE)]); // lint:allow
    assert!(sweep("Working…", 0.5, 3.0, palette, false).len() > 1, "unreduced sweeps across the label");
    assert!(sweep("", 0.5, 3.0, palette, true).is_empty());
}

#[test]
fn reduced_motion_schedules_no_ticks() {
    omgui_ui_kit::motion::set_preference(Some(false));
    assert_eq!(tick_every(true, true, false), Some(every_step()));
    assert_eq!(tick_every(true, false, true), Some(frame()));
    assert_eq!(tick_every(false, false, true), Some(UNFOCUSED));
    assert_eq!(tick_every(true, false, false), None);
    omgui_ui_kit::motion::set_preference(Some(true));
    for (focused, keyword, working) in [(true, true, true), (true, false, true), (false, false, true), (true, true, false)] {
        assert_eq!(tick_every(focused, keyword, working), None);
    }
}
