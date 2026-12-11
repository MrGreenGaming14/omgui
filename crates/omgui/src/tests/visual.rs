use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use iced::advanced::{clipboard, renderer::{self, Headless}, widget::operation};
use iced::widget::{Id, column, container, row, space};
use iced::{Alignment, Element, Event, Fill, Renderer, Size, mouse, window};
use iced_runtime::core::{theme::Base, time::Instant};
use iced_runtime::user_interface::{Cache, UserInterface};
use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
use sha2::{Digest, Sha256};

use crate::app::tests::TestApp;
use omgui_ui_chat::chat;
use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::icons::{Icon, colored};
use omgui_ui_kit::style::{self, ButtonKind, Surface, Tone};
use omgui_ui_kit::theme::{self, ColorRole as C, SpaceRole as Sp, TextRole as T, Variant, builtin_tokens, set_active, sp, text_size};
use omgui_ui_kit::{fonts, widgets};

#[cfg(target_os = "linux")]
mod composer_viewport;
mod workspace;

const FIELD_ID: &str = "astryx-visual-title";
const VIEWPORT: Size = Size::new(840.0, 480.0);
const SCALE: f32 = 2.0;

fn fixture(app: &App) -> Element<'_, Message> {
    widgets::side_nav(
        Some("Workspace"),
        [(0, "Chat", None), (1, "Files", None), (2, "Settings", None)],
        0,
        |_| Message::Tick,
        move || fixture_body(app),
    )
}

fn fixture_body(app: &App) -> Element<'_, Message> {
    let title = widgets::field("Title", "Release review", Message::Notice).id(FIELD_ID);
    let review = widgets::card(column![
        widgets::label("Draft details", T::Heading, Tone::Normal),
        widgets::labeled("Title", title),
        widgets::action("Schedule draft", ButtonKind::Secondary, None),
    ].spacing(sp(Sp::S))).width(Fill);
    let warning = row![
        colored(Icon::TriangleAlert, text_size(T::Body), theme::tokens().color(C::OnWarnFill)),
        widgets::plain("Local draft", T::Label),
    ].spacing(sp(Sp::Xs)).align_y(Alignment::Center);
    let confirm = widgets::confirm("This cannot be undone.", "Delete draft", "Cancel", Some(Message::Tick), Message::Tick);
    let warning = container(warning).width(Fill).padding(style::surface_padding(Surface::Warning, sp(Sp::S))).style(style::container(Surface::Warning));
    let warning = container(column![warning, confirm].spacing(sp(Sp::S)))
        .width(Fill)
        .padding(style::surface_padding(Surface::Attention, sp(Sp::M)))
        .style(style::container(Surface::Attention));
    column![
        widgets::label("Chat workspace", T::Title, Tone::Normal),
        review,
        warning,
        space().height(Fill),
        chat::view_composer(app, None),
    ].height(Fill).spacing(sp(Sp::M)).into()
}

fn tiny_skia() -> Renderer {
    fonts::load_builtin();
    let renderer = futures::executor::block_on(<Renderer as Headless>::new(
        fonts::DEFAULT,
        iced::Settings::default().default_text_size,
        Some("tiny-skia"),
    )).expect("headless TinySkia renderer");
    assert_eq!(renderer.name(), "tiny-skia");
    renderer
}

#[test]
fn astryx_native_goldens() {
    // No live session, startup tasks, project files, or transient workspace path in the image.
    let mut test = TestApp::test("review");
    test.app.shell.workspace.cwd = PathBuf::from("/dev/null");
    test.app.shell.workspace.recent.clear();
    drop(chat::unsent(&mut test.app, None, "Summarize the release notes and list open decisions."));

    let mut renderer = tiny_skia();
    let physical = Size::new((VIEWPORT.width * SCALE) as u32, (VIEWPORT.height * SCALE) as u32);
    let capture = env::var_os("OMGUI_ASTRYX_CAPTURE_DIR").map(PathBuf::from);
    if let Some(dir) = &capture {
        fs::create_dir_all(dir).expect("create Astryx PNG capture directory");
    }

    let mut hashes = String::new();
    for variant in [Variant::Light, Variant::Dark] {
        let tokens = builtin_tokens(variant);
        set_active((*tokens).clone());
        let theme = tokens.theme();
        let base = theme.base();
        let mut ui = UserInterface::build(fixture(&test.app), VIEWPORT, Cache::default(), &mut renderer);
        ui.operate(&renderer, &mut operation::focusable::focus::<()>(Id::new(FIELD_ID)));
        let cursor = mouse::Cursor::Unavailable;
        // Keep the input focus style, but suppress the caret's time-dependent blink.
        let events = [Event::Window(window::Event::Unfocused), Event::Window(window::Event::RedrawRequested(Instant::now()))];
        let _ = ui.update(&events, cursor, &mut renderer, &mut clipboard::Null, &mut Vec::new());
        ui.draw(&mut renderer, &theme, &renderer::Style { text_color: base.text_color }, cursor);
        let rgba = renderer.screenshot(physical, SCALE, base.background_color);
        assert_eq!(rgba.len(), physical.width as usize * physical.height as usize * 4);
        let name = variant.as_str();
        let mut png = Vec::new();
        PngEncoder::new(&mut png).write_image(&rgba, physical.width, physical.height, ExtendedColorType::Rgba8)
            .expect("encode Astryx PNG");
        for byte in Sha256::digest(&png) { write!(hashes, "{byte:02x}").unwrap(); }
        writeln!(hashes, "  {name}.png").unwrap();
        if let Some(dir) = &capture {
            fs::write(dir.join(format!("{name}.png")), png).expect("write Astryx PNG capture");
        }
    }

    const REFERENCE: &str = "native-tiny-skia-linux-x86_64.sha256";
    if env::var_os("OMGUI_BLESS_ASTRYX").is_some_and(|value| value == "1") {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/astryx");
        fs::write(dir.join(REFERENCE), hashes).expect("write Astryx golden hashes");
    } else {
        let expected = include_str!("../../tests/fixtures/astryx/native-tiny-skia-linux-x86_64.sha256");
        assert_eq!(hashes, expected, "Astryx native screenshot changed; use OMGUI_ASTRYX_CAPTURE_DIR to review PNGs before blessing with OMGUI_BLESS_ASTRYX=1");
    }
}
