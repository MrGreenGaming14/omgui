use super::*;
use crate::app::tests::TestApp;
use omgui_ui_kit::theme::{GroundGradient, GroundPattern, Paint, Variant, builtin_tokens, set_active};

const WHITE: Color = Color::WHITE;
const BLACK: Color = Color::BLACK;

fn input<'a>(pixels: &'a [[u8; 4]], text: Color, min: f32) -> Input<'a> {
    Input { ground: BLACK, backdrop: [0.0; 3], gradient: &[], image: Some((pixels, 1.0)), pattern: None, tint: None, text, min }
}

#[test]
fn white_image_under_white_text_gets_a_dark_tint_reaching_the_minimum() {
    let white = [[255, 255, 255, 255]; 16];
    let Verdict::Tinted { tint, before, after } = evaluate(&input(&white, WHITE, 4.5)) else { panic!("expected a tint") };
    assert!(before < 1.5, "white on white is nearly unreadable: {before}");
    assert!(after >= 4.5, "tint reaches 4.5:1: {after}");
    assert_eq!((tint.r, tint.g, tint.b), (0.0, 0.0, 0.0), "a dark tint for white text");
    assert!(tint.a < 1.0, "the smallest sufficient alpha is used, not a solid fill");
    let applied = evaluate(&Input { tint: Some(tint), ..input(&white, WHITE, 4.5) });
    assert!(matches!(applied, Verdict::Fine(worst) if worst >= 4.5), "{applied:?}");
}

#[test]
fn black_image_under_black_text_gets_a_light_tint() {
    let black = [[0, 0, 0, 255]; 16];
    let Verdict::Tinted { tint, after, .. } = evaluate(&Input { ground: WHITE, backdrop: [1.0; 3], ..input(&black, BLACK, 4.5) }) else { panic!("expected a tint") };
    assert!(after >= 4.5);
    assert_eq!((tint.r, tint.g, tint.b), (1.0, 1.0, 1.0));
}

#[test]
fn unreachable_minimum_falls_back_to_plain_and_zero_opts_out() {
    let white = [[255, 255, 255, 255]; 4];
    assert!(matches!(evaluate(&input(&white, WHITE, 30.0)), Verdict::Plain { .. }));
    assert!(matches!(evaluate(&input(&white, WHITE, 0.0)), Verdict::Fine(_)), "min_contrast = 0 disables the check");
}

#[test]
fn text_between_the_darkest_and_brightest_samples_counts_as_unreadable() {
    let mixed = [[0, 0, 0, 255], [255, 255, 255, 255]];
    let grey = Color::from_rgb(0.5, 0.5, 0.5);
    assert!(matches!(evaluate(&input(&mixed, grey, 4.5)), Verdict::Tinted { .. } | Verdict::Plain { .. }));
}

#[test]
fn readable_ground_needs_no_tint() {
    let dark = [[10, 10, 10, 255]; 4];
    assert!(matches!(evaluate(&input(&dark, WHITE, 4.5)), Verdict::Fine(worst) if worst > 4.5));
}

#[test]
fn placement_follows_fit_and_alignment() {
    let image = Size::new(200.0, 100.0);
    let bounds = Size::new(400.0, 400.0);
    assert_eq!(place(image, bounds, GroundFit::Fill, GroundAlign::Center), Rectangle::new(Point::ORIGIN, bounds));
    assert_eq!(place(image, bounds, GroundFit::Cover, GroundAlign::Center), Rectangle::new(Point::new(-200.0, 0.0), Size::new(800.0, 400.0)));
    assert_eq!(place(image, bounds, GroundFit::Contain, GroundAlign::Top), Rectangle::new(Point::new(0.0, 0.0), Size::new(400.0, 200.0)));
    assert_eq!(place(image, bounds, GroundFit::Contain, GroundAlign::BottomRight), Rectangle::new(Point::new(0.0, 200.0), Size::new(400.0, 200.0)));
    assert_eq!(place(image, bounds, GroundFit::Center, GroundAlign::Center), Rectangle::new(Point::new(100.0, 150.0), image));
}

#[test]
fn tiles_cover_the_whole_area() {
    let bounds = Size::new(450.0, 320.0);
    let rects = tiles(Size::new(100.0, 80.0), bounds, GroundAlign::TopLeft);
    for (x, y) in [(0.0, 0.0), (449.0, 0.0), (0.0, 319.0), (449.0, 319.0), (225.0, 160.0)] {
        assert!(rects.iter().any(|r| r.contains(Point::new(x, y))), "({x}, {y}) is covered");
    }
}

#[test]
fn marks_are_deterministic_and_stable_across_resizes() {
    let big = Size::new(800.0, 600.0);
    let a = marks(PatternKind::Stars, big, 24.0, 2.0, 7);
    assert_eq!(a, marks(PatternKind::Stars, big, 24.0, 2.0, 7), "same seed, same stars");
    assert_ne!(a, marks(PatternKind::Stars, big, 24.0, 2.0, 8), "another seed moves the stars");
    let small = marks(PatternKind::Stars, Size::new(400.0, 300.0), 24.0, 2.0, 7);
    assert!(small.iter().all(|m| a.contains(m)), "a smaller window keeps the same stars");
    assert!(!a.is_empty() && a.len() < 34 * 25, "stars fill some cells, not all");
    assert_eq!(marks(PatternKind::Dots, big, 24.0, 2.0, 0).len(), 34 * 25, "one dot per cell");
}

fn png(dir: &Path, name: &str, width: u32, height: u32, pixel: [u8; 4]) -> PathBuf {
    let path = dir.join(name);
    ::image::RgbaImage::from_pixel(width, height, ::image::Rgba(pixel)).save(&path).expect("a png");
    path
}

#[test]
fn decode_keeps_small_images_and_samples_them() {
    let dir = tempfile::tempdir().unwrap();
    let path = png(dir.path(), "a.png", 200, 100, [255, 255, 255, 255]);
    let decoded = decode(&path).expect("decodes");
    assert_eq!(decoded.size, (200, 100));
    assert!(decoded.notice.is_none());
    assert_eq!(decoded.samples.len(), 64 * 64);
    assert!(decoded.samples.iter().all(|p| *p == [255, 255, 255, 255]));
}

#[test]
fn decode_downscales_large_images_with_a_notice() {
    let dir = tempfile::tempdir().unwrap();
    let path = png(dir.path(), "big.png", 80, 40, [10, 20, 30, 255]);
    let decoded = decode_limited(&path, MAX_BYTES, 20).expect("decodes");
    assert_eq!(decoded.size, (20, 10));
    assert!(decoded.notice.as_deref().is_some_and(|n| n.contains("80×40") && n.contains("20×10")));
}

#[test]
fn decode_refuses_oversize_and_broken_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = png(dir.path(), "a.png", 64, 64, [1, 2, 3, 255]);
    let refused = decode_limited(&path, 100, MAX_SIDE).expect_err("too big");
    assert!(refused.starts_with("Theme:") && refused.contains("refused"), "{refused}");
    let junk = dir.path().join("junk.png");
    std::fs::write(&junk, b"not an image").unwrap();
    assert!(decode(&junk).is_err());
    assert!(decode(&dir.path().join("missing.png")).is_err());
}

fn decoded_image() -> Decoded {
    Decoded { handle: Handle::from_rgba(1, 1, vec![255u8; 4]), size: (1, 1), samples: Arc::from(vec![[255u8; 4]]), notice: None }
}

#[test]
fn state_starts_one_decode_per_change_and_ignores_stale_results() {
    let mut state = State::default();
    let stamp = Some(SystemTime::UNIX_EPOCH);
    let a = PathBuf::from("a.png");
    let (first, path) = state.request(Some((a.clone(), stamp))).expect("a new image starts a decode");
    assert_eq!(path, a);
    assert!(state.loading());
    assert!(state.request(Some((a.clone(), stamp))).is_none(), "unchanged path and mtime don't decode again");
    let later = Some(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1));
    let (second, _) = state.request(Some((a.clone(), later))).expect("a new mtime decodes again");
    assert!(state.finish(first, Ok(decoded_image())).is_empty());
    assert!(state.image().is_none() && state.loading(), "the stale result is dropped and the current load continues");
    assert!(state.finish(second, Ok(decoded_image())).is_empty());
    assert!(state.image().is_some() && !state.loading() && !state.failed());
    let (third, _) = state.request(Some((PathBuf::from("b.png"), stamp))).unwrap();
    assert!(state.image().is_some(), "the old image stays up while the next one loads");
    assert_eq!(state.finish(third, Err("Theme: broken".into())), ["Theme: broken"]);
    assert!(state.image().is_none() && state.failed() && !state.loading());
    assert!(state.request(None).is_none());
    assert!(!state.failed() && !state.loading());
}

fn ground(image: Option<PathBuf>, gradient: bool) -> GroundSpec {
    GroundSpec {
        image,
        fit: GroundFit::Cover,
        align: GroundAlign::Center,
        opacity: 1.0,
        tint: None,
        attach: GroundAttach::Window,
        gradient: gradient.then(|| GroundGradient { angle: 160.0, stops: vec![(Paint::Literal(BLACK), 0.0), (Paint::Literal(Color::from_rgb(0.1, 0.0, 0.2)), 1.0)] }),
        pattern: Some(GroundPattern { kind: PatternKind::Dots, color: Paint::Literal(Color::from_rgba(1.0, 1.0, 1.0, 0.1)), spacing: 24.0, size: 1.5, seed: 0 }),
        min_contrast: 4.5,
    }
}

fn activate(spec: Option<GroundSpec>) {
    let mut set = (*builtin_tokens(Variant::Dark)).clone();
    set.ground = spec;
    set_active(set);
}

fn renders_probe(app: &App, per_tile: bool) -> bool {
    let content: Element<'_, Message> = iced::widget::text("ground-probe").into();
    let element = if per_tile { tile(app, 1u8, content) } else { layer(app, content) };
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(400.0, 300.0), element);
    ui.find("ground-probe").is_ok()
}

#[test]
fn without_a_ground_nothing_wraps_the_content() {
    let test: TestApp = crate::app::tests::TestApp::test("ground-none");
    activate(None);
    assert!(!active(&test.app));
    assert!(layers::<Message>(&test.app, Mode::Tile(0)).is_none());
    assert!(renders_probe(&test.app, false) && renders_probe(&test.app, true));
}

#[test]
fn gradient_only_theme_draws_behind_the_content() {
    let test: TestApp = crate::app::tests::TestApp::test("ground-gradient");
    let mut spec = ground(None, true);
    spec.pattern = None;
    activate(Some(spec));
    assert!(active(&test.app));
    assert!(renders_probe(&test.app, false), "content still renders on top of the ground");
    assert!(layers::<Message>(&test.app, Mode::Tile(0)).is_none(), "attach = window draws nothing per tile");
}

#[test]
fn tile_attachment_draws_per_pane_and_only_the_base_at_the_root() {
    let test: TestApp = crate::app::tests::TestApp::test("ground-tile");
    let mut spec = ground(None, true);
    spec.attach = GroundAttach::Tile;
    activate(Some(spec));
    assert!(layers::<Message>(&test.app, Mode::Tile(3)).is_some());
    assert!(renders_probe(&test.app, false) && renders_probe(&test.app, true));
}

#[test]
fn a_white_image_under_light_text_gives_one_notice_and_a_passing_tint() {
    let dir = tempfile::tempdir().unwrap();
    let path = png(dir.path(), "white.png", 32, 32, [255, 255, 255, 255]);
    let mut test: TestApp = crate::app::tests::TestApp::test("ground-contrast");
    test.app.shell.notice = None;
    activate(Some(ground(Some(path.clone()), false)));
    drop(sync(&mut test.app));
    assert!(test.app.ground().loading(), "the decode starts off the UI thread");
    let ticket = test.app.ground().ticket;
    decoded(&mut test.app, ticket, decode(&path));
    assert!(test.app.ground().image().is_some());
    let notice = test.app.shell.notice.clone().expect("a contrast notice");
    assert_eq!(notice.matches("leaves text").count(), 1, "{notice}");
    let Fix::Tint(tint) = test.app.ground().fix() else { panic!("a tint was chosen") };
    drop(sync(&mut test.app));
    drop(sync(&mut test.app));
    assert_eq!(test.app.shell.notice.as_deref(), Some(notice.as_str()), "the same verdict isn't announced again");

    let text = tokens().color(ColorRole::Text);
    let samples = Arc::clone(&test.app.ground().image().unwrap().samples);
    let verdict = evaluate(&Input { tint: Some(tint), ..input(&samples, text, 4.5) });
    assert!(matches!(verdict, Verdict::Fine(worst) if worst >= 4.5), "{verdict:?}");
}

#[test]
fn a_missing_image_reports_once_and_keeps_the_rest_of_the_ground() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gone.png");
    let mut test: TestApp = crate::app::tests::TestApp::test("ground-missing");
    test.app.shell.notice = None;
    activate(Some(ground(Some(path.clone()), true)));
    drop(sync(&mut test.app));
    let ticket = test.app.ground().ticket;
    decoded(&mut test.app, ticket, decode(&path));
    assert!(test.app.ground().failed() && test.app.ground().image().is_none());
    assert!(test.app.shell.notice.as_deref().is_some_and(|n| n.contains("can't use the ground image")));
    assert!(renders_probe(&test.app, false), "the gradient and pattern still draw");
    drop(sync(&mut test.app));
    assert_eq!(test.app.ground().ticket, ticket, "a failed image isn't retried until it changes");
}

#[test]
fn detached_windows_draw_the_full_ground_even_for_tile_attachment() {
    let test: TestApp = crate::app::tests::TestApp::test("ground-detached");
    let mut spec = ground(None, true);
    spec.attach = GroundAttach::Tile;
    activate(Some(spec));
    let content: Element<'_, Message> = iced::widget::text("ground-probe").into();
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(400.0, 300.0), detached(&test.app, content));
    assert!(ui.find("ground-probe").is_ok());
    assert!(layers::<Message>(&test.app, Mode::Detached).is_some());
}
