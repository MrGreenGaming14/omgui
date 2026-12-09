use std::path::PathBuf;

use iced::{Color, Element, Size};
use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::ground::{Input, Mode, Verdict, evaluate};
use omgui_ui_kit::style::Tone;
use omgui_ui_kit::theme::{ColorRole, GroundAlign, GroundAttach, GroundFit, GroundGradient, GroundPattern, GroundSpec, Paint, PatternKind, TextRole, Variant, builtin_tokens, set_active, tokens};
use omgui_ui_kit::widgets::label;
use omgui_ui_shell::ground::{StateAccess, active, detached, layer, sync, tile};

use crate::app::tests::TestApp;

fn ground(image: Option<PathBuf>, gradient: bool) -> GroundSpec {
    GroundSpec {
        image,
        fit: GroundFit::Cover,
        align: GroundAlign::Center,
        opacity: 1.0,
        tint: None,
        attach: GroundAttach::Window,
        gradient: gradient.then(|| GroundGradient { angle: 160.0, stops: vec![(Paint::Literal(Color::BLACK), 0.0), (Paint::Literal(Color::from_rgb(0.1, 0.0, 0.2)), 1.0)] }), // lint:allow — fixed gradient fixture
        pattern: Some(GroundPattern { kind: PatternKind::Dots, color: Paint::Literal(Color::from_rgba(1.0, 1.0, 1.0, 0.1)), spacing: 24.0, size: 1.5, seed: 0 }), // lint:allow — fixed pattern fixture
        min_contrast: 4.5,
    }
}

fn activate(spec: Option<GroundSpec>) {
    let mut set = (*builtin_tokens(Variant::Dark)).clone();
    set.ground = spec;
    set_active(set);
}

fn renders_probe(app: &App, per_tile: bool) -> bool {
    let content: Element<'_, Message> = label("ground-probe", TextRole::Body, Tone::Normal).into();
    let element = if per_tile { tile(app, 1u8, content) } else { layer(app, content) };
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(400.0, 300.0), element);
    ui.find("ground-probe").is_ok()
}

#[test]
fn without_a_ground_nothing_wraps_the_content() {
    let test = TestApp::test("ground-none");
    activate(None);
    assert!(!active(&test.app));
    assert!(test.app.ground().layers::<Message>(&tokens(), Mode::Tile(0)).is_none());
    assert!(renders_probe(&test.app, false) && renders_probe(&test.app, true));
}

#[test]
fn gradient_only_theme_draws_behind_the_content() {
    let test = TestApp::test("ground-gradient");
    let mut spec = ground(None, true);
    spec.pattern = None;
    activate(Some(spec));
    assert!(active(&test.app));
    assert!(renders_probe(&test.app, false), "content still renders on top of the ground");
    assert!(test.app.ground().layers::<Message>(&tokens(), Mode::Tile(0)).is_none(), "attach = window draws nothing per tile");
}

#[test]
fn tile_attachment_draws_per_pane_and_only_the_base_at_the_root() {
    let test = TestApp::test("ground-tile");
    let mut spec = ground(None, true);
    spec.attach = GroundAttach::Tile;
    activate(Some(spec));
    assert!(test.app.ground().layers::<Message>(&tokens(), Mode::Tile(3)).is_some());
    assert!(renders_probe(&test.app, false) && renders_probe(&test.app, true));
}

#[test]
fn a_white_image_under_light_text_gives_one_notice_and_a_passing_tint() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("white.png");
    image::RgbaImage::from_pixel(32, 32, image::Rgba([255u8; 4])).save(&path).expect("a png");
    let mut test = TestApp::test("ground-contrast");
    test.app.shell.notice = None;
    activate(Some(ground(Some(path), false)));
    let decode = sync(&mut test.app);
    assert!(test.app.ground().loading(), "the decode starts off the UI thread");
    test.run(decode);
    assert!(test.app.ground().image().is_some());
    let notice = test.app.shell.notice.clone().expect("a contrast notice");
    assert_eq!(notice.matches("leaves text").count(), 1, "{notice}");
    let Some(Verdict::Tinted { tint, .. }) = test.app.ground().verdict() else { panic!("a tint was chosen") };
    drop(sync(&mut test.app));
    drop(sync(&mut test.app));
    assert_eq!(test.app.shell.notice.as_deref(), Some(notice.as_str()), "the same verdict isn't announced again");

    let text = tokens().color(ColorRole::Text);
    let samples = &test.app.ground().image().unwrap().samples;
    let verdict = evaluate(&Input { ground: Color::BLACK, backdrop: [0.0; 3], gradient: &[], image: Some((samples, 1.0)), pattern: None, tint: Some(tint), text, min: 4.5 }); // lint:allow — known contrast fixture
    assert!(matches!(verdict, Verdict::Fine(worst) if worst >= 4.5), "{verdict:?}");
}

#[test]
fn a_missing_image_reports_once_and_keeps_the_rest_of_the_ground() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gone.png");
    let mut test = TestApp::test("ground-missing");
    test.app.shell.notice = None;
    activate(Some(ground(Some(path), true)));
    let decode = sync(&mut test.app);
    test.run(decode);
    assert!(test.app.ground().failed() && test.app.ground().image().is_none());
    assert!(test.app.shell.notice.as_deref().is_some_and(|n| n.contains("can't use the ground image")));
    assert!(renders_probe(&test.app, false), "the gradient and pattern still draw");
    assert!(iced_runtime::task::into_stream(sync(&mut test.app)).is_none(), "a failed image isn't retried until it changes");
}

#[test]
fn detached_windows_draw_the_full_ground_even_for_tile_attachment() {
    let test = TestApp::test("ground-detached");
    let mut spec = ground(None, true);
    spec.attach = GroundAttach::Tile;
    activate(Some(spec));
    let content: Element<'_, Message> = label("ground-probe", TextRole::Body, Tone::Normal).into();
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(400.0, 300.0), detached(&test.app, content));
    assert!(ui.find("ground-probe").is_ok());
    assert!(test.app.ground().layers::<Message>(&tokens(), Mode::Detached).is_some());
}
