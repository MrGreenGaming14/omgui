use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use iced::advanced::renderer::{self, Headless};
use iced::{Renderer, Size, Theme, mouse};
use iced_runtime::core::theme::Base;
use iced_runtime::user_interface::{Cache, UserInterface};
use image::{Rgba, RgbaImage};
use omgui_ui_kit::style::{self, Surface};
use omgui_ui_kit::theme::contrast::{luminance, ratio};
use omgui_ui_kit::{fonts, motion};

use super::*;
use omgui_ui_kit::theme::{TokenSet, TokenValue, Variant, builtin_tokens, set_active};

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

// Keep the three runs distinct in the mask. Saturated primaries identify full
// glyph coverage without guessing the stock foreground or its composited RGB.
const MASK_INKS: [[u8; 4]; 3] = [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]];

fn raster_working(renderer: &mut Renderer, theme: &Theme, phase: u8) -> RgbaImage {
    const VIEWPORT: Size = Size::new(160.0, 48.0);
    const SCALE: f32 = 4.0;
    let element = container(view(WORKING.into(), None, phase))
        .width(Length::Fill).height(Length::Fill)
        .padding(style::surface_padding(Surface::Composer, Padding::ZERO))
        .style(style::container(Surface::Composer));
    let base = theme.base();
    let mut ui = UserInterface::build(element, VIEWPORT, Cache::default(), renderer);
    // No redraw event: the spinner stays at its initial angle, and the label
    // receives the chosen phase directly instead of consulting a clock.
    ui.draw(renderer, theme, &renderer::Style { text_color: base.text_color }, mouse::Cursor::Unavailable);
    let size = Size::new((VIEWPORT.width * SCALE) as u32, (VIEWPORT.height * SCALE) as u32);
    RgbaImage::from_raw(size.width, size.height, renderer.screenshot(size, SCALE, base.background_color))
        .expect("a complete Working status raster")
}

fn pixel_luminance(&Rgba([r, g, b, _]): &Rgba<u8>) -> f32 {
    luminance([r, g, b].map(|channel| f32::from(channel) / 255.0))
}

fn assert_glyph_contrast(case: &str, raster: &RgbaImage, mask: &RgbaImage, fills: usize) {
    // Well to the right of the glyphs, inside the same composer surface.
    let backdrop = raster.get_pixel(raster.width() * 7 / 8, raster.height() / 2);
    let backdrop_luminance = pixel_luminance(backdrop);
    let mut sampled = BTreeSet::new();
    for (pixel, marker) in raster.pixels().zip(mask.pixels()) {
        if !MASK_INKS.contains(&marker.0) || !sampled.insert(pixel.0) { continue }
        let contrast = ratio(pixel_luminance(pixel), backdrop_luminance);
        assert!(contrast >= 4.5, "{case}: glyph fill {pixel:?} over {backdrop:?} measures {contrast:.2}:1 (need 4.5:1)");
    }
    assert_eq!(sampled.len(), fills, "{case}: distinct interior glyph fills: {sampled:?}");
}

#[test]
fn working_label_raster_contrast() {
    struct Restore(Arc<TokenSet>, Option<bool>);
    impl Drop for Restore {
        fn drop(&mut self) {
            set_active((*self.0).clone());
            motion::set_preference(self.1);
        }
    }
    let _restore = Restore(tokens(), motion::preference());
    fonts::load_builtin();
    let mut renderer = futures::executor::block_on(<Renderer as Headless>::new(
        fonts::DEFAULT, iced::Settings::default().default_text_size, Some("tiny-skia"),
    )).expect("headless TinySkia renderer");
    assert_eq!(renderer.name(), "tiny-skia");
    let captures = std::env::var_os("OMGUI_WORKING_CAPTURE_DIR").map(PathBuf::from);
    if let Some(dir) = &captures { std::fs::create_dir_all(dir).expect("create Working status capture directory"); }

    const MID: u8 = PHASES / 2;
    const LATE: u8 = PHASES * 2 / 3;
    for variant in [Variant::Light, Variant::Dark] {
        let stock = builtin_tokens(variant);
        set_active((*stock).clone());
        let theme = stock.theme();
        let name = variant.as_str();
        motion::set_preference(Some(false));
        let mid = raster_working(&mut renderer, &theme, MID);
        let late = raster_working(&mut renderer, &theme, LATE);
        motion::set_preference(Some(true));
        let reduced = raster_working(&mut renderer, &theme, MID);
        if let Some(dir) = &captures {
            for (phase, raster) in [("mid", &mid), ("late", &late), ("reduced", &reduced)] {
                raster.save(dir.join(format!("{name}-{phase}.png"))).expect("write Working status PNG");
            }
        }
        assert!(reduced == raster_working(&mut renderer, &theme, LATE), "{name}: Reduce motion must keep the status static");

        let mut mask = (*stock).clone();
        for (key, [r, g, b, _]) in ["color.shimmer.base", "color.shimmer.mid", "color.shimmer.peak"].into_iter().zip(MASK_INKS) {
            mask.apply(key, TokenValue::Color(Color::from_rgb8(r, g, b))).unwrap();
        }
        mask.apply("color.loader", TokenValue::Color(Color::TRANSPARENT)).unwrap();
        set_active(mask);
        let reduced_mask = raster_working(&mut renderer, &theme, MID);
        assert_glyph_contrast(&format!("{name} reduced"), &reduced, &reduced_mask, 1);
        motion::set_preference(Some(false));
        let mid_mask = raster_working(&mut renderer, &theme, MID);
        let late_mask = raster_working(&mut renderer, &theme, LATE);
        assert_glyph_contrast(&format!("{name} mid sweep"), &mid, &mid_mask, 3);
        assert_glyph_contrast(&format!("{name} late sweep"), &late, &late_mask, 3);
        let moves = mid.pixels().zip(late.pixels()).zip(mid_mask.pixels().zip(late_mask.pixels()))
            .any(|((before, after), (a, b))| MASK_INKS.contains(&a.0) && MASK_INKS.contains(&b.0) && a != b && before != after);
        assert!(moves, "{name}: the sweep must change the fill at the same interior glyph position");
    }
}
