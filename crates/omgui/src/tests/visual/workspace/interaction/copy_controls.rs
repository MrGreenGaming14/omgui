use super::*;
use iced::advanced::{widget::Operation as _, Clipboard};
use iced::event::Status;
use iced::keyboard::{Key, Modifiers};
use iced::{Rectangle, Theme};
use iced_test::Selector as _;
use iced_test::simulator::{click, press_key, release_key};
use operation::Outcome;

const PROMPT: &str = "Review the copyable release note.";
const DRAFT: &str = "Leave this draft unsent";
const SENTINEL: &str = "existing clipboard contents";
const CODE: &str = "  let café = 1;  \n\n  finish(café);\n";
const CURSOR: mouse::Cursor = mouse::Cursor::Unavailable;

type Ui<'a> = UserInterface<'a, Message, Theme, Renderer>;

#[derive(Default)]
struct ClipboardLog(Vec<(clipboard::Kind, String)>);

impl Clipboard for ClipboardLog {
    fn read(&self, kind: clipboard::Kind) -> Option<String> {
        self.0.iter().rev().find_map(|(target, text)| (*target == kind).then(|| text.clone()))
    }

    fn write(&mut self, kind: clipboard::Kind, contents: String) { self.0.push((kind, contents)); }
}

struct Replay<'a> {
    test: &'a mut TestApp,
    renderer: &'a mut Renderer,
    cache: Cache,
    clipboard: ClipboardLog,
}

impl Replay<'_> {
    fn step<T>(
        &mut self, events: &[Event], cursor: mouse::Cursor, inspect: impl FnOnce(&mut Ui<'_>, &mut Renderer) -> T,
    ) -> (T, Vec<Status>) {
        let (cache, result, statuses) = replay_frame(
            self.test, self.renderer, std::mem::take(&mut self.cache), events, cursor, &mut self.clipboard, inspect,
        );
        self.cache = cache;
        (result, statuses)
    }

    fn tab(&mut self, modifiers: Modifiers) -> Option<Rectangle> {
        let key = Key::Named(Named::Tab);
        let Message::Key(pressed) = shortcut(key.clone(), modifiers) else { unreachable!() };
        let before = self.clipboard.0.len();
        let (focus, _) = self.step(&[Event::Keyboard(pressed), release_key(key)], CURSOR, focused_bounds);
        assert_eq!(self.clipboard.0.len(), before, "traversal must not copy");
        focus
    }

    fn activate(&mut self, expected: &str) {
        for (key, text) in [(Named::Enter, None), (Named::Space, Some(" ".into()))] {
            let before = self.clipboard.0.len();
            let (_, pressed) = self.step(&[press_key(key, text)], CURSOR, |_, _| ());
            assert_eq!(pressed, [Status::Captured], "{key:?} down belongs to the focused control");
            assert_eq!(self.clipboard.0.len(), before, "{key:?} down must not copy yet");
            let (_, released) = self.step(&[release_key(key)], CURSOR, |_, _| ());
            assert_eq!(released, [Status::Captured], "{key:?} up belongs to the same control");
            self.assert_copied(before, expected);
        }
    }

    fn pointer_copy(&mut self, bounds: Rectangle, expected: &str) {
        let before = self.clipboard.0.len();
        let events = click().collect::<Vec<_>>();
        self.step(&events, mouse::Cursor::Available(bounds.center()), |_, _| ());
        self.assert_copied(before, expected);
    }

    fn assert_copied(&self, before: usize, expected: &str) {
        let writes = &self.clipboard.0[before..];
        let [(target, contents)] = writes else { panic!("expected one write of {expected:?}, got {writes:?}") };
        assert_eq!(*target, clipboard::Kind::Standard);
        assert_eq!(contents, expected);
    }

    fn screenshot(&mut self, theme: &Theme) -> Vec<u8> {
        self.step(&[], CURSOR, |ui, renderer| {
            let base = theme.base();
            ui.draw(renderer, theme, &renderer::Style { text_color: base.text_color }, CURSOR);
            renderer.screenshot(physical_size(), 1., base.background_color)
        }).0
    }
}

fn visible_label(ui: &mut Ui<'_>, renderer: &Renderer, label: &str, below: f32) -> Rectangle {
    let mut find = (|candidate: Candidate<'_>| match candidate {
        Candidate::Text { content, visible_bounds: Some(bounds), .. } if content == label && bounds.y > below => Some(bounds),
        _ => None,
    }).find();
    ui.operate(renderer, &mut operation::black_box(&mut find));
    let Outcome::Some(Some(bounds)) = find.finish() else { panic!("{label} must be visible in Chat") };
    bounds
}

fn focused_bounds(ui: &mut Ui<'_>, renderer: &mut Renderer) -> Option<Rectangle> {
    let mut find = iced_test::selector::is_focused().find();
    ui.operate(renderer, &mut operation::black_box(&mut find));
    let Outcome::Some(Some(target)) = find.finish() else { return None };
    target.visible_bounds()
}

fn physical_size() -> Size<u32> { Size::new(WORKSPACE_SIZE.width as u32, WORKSPACE_SIZE.height as u32) }

fn focus_is_drawn(a: &[u8], b: &[u8], bounds: Rectangle) -> bool {
    let area = bounds.expand(2.).intersection(&Rectangle::with_size(WORKSPACE_SIZE)).unwrap();
    let stride = physical_size().width as usize * 4;
    let left = area.x.floor() as usize * 4;
    let right = (area.x + area.width).ceil() as usize * 4;
    (area.y.floor() as usize..(area.y + area.height).ceil() as usize).any(|y| {
        let row = y * stride + left..y * stride + right;
        a[row.clone()] != b[row]
    })
}

#[test]
fn workspace_chat_copy_controls_support_tab_enter_and_space() {
    let mut test = workspace();
    test.app.profiles_mut().profile.transcript_style = omgui_settings::app::TilePresentation::Detailed;
    let session = omgui_bus::SessionId::from(test.session(PROMPT));
    let reply = format!("The **release note** uses this sample.\n\n```math\nx+1\n```\n\n```rust\n{CODE}```");
    let s = test.app.sessions().active().unwrap();
    let turn = sessions::turns(&s.dom).last().unwrap().id;
    let assistant = s.dom.children_of_kind(turn, K::Message).last().unwrap().id;
    DomWriter::new(s.writer.as_deref().unwrap()).set_text(assistant, &reply).unwrap();
    test.until("the assistant markdown arrives", |app| {
        app.sessions().active().unwrap().dom.get(assistant).is_some_and(|node| node.text == reply)
    });
    drop(chat::unsent(&mut test.app, Some(&session), DRAFT));
    assert_eq!(chat::draft_text(&test.app, Some(&session)), DRAFT);
    test.app.shell.windows.main = Some(window::Id::unique());
    test.app.shell.workspace.cwd = PathBuf::from("/dev/null");
    test.app.shell.workspace.recent.clear();
    let capture = env::var_os("OMGUI_COPY_CAPTURE_DIR").map(PathBuf::from);
    if let Some(dir) = &capture { fs::create_dir_all(dir).unwrap(); }
    let mut renderer = tiny_skia();

    for variant in [Variant::Light, Variant::Dark] {
        let tokens = builtin_tokens(variant);
        set_active((*tokens).clone());
        let mut replay = Replay { test: &mut test, renderer: &mut renderer, cache: Cache::new(), clipboard: ClipboardLog::default() };
        replay.clipboard.write(clipboard::Kind::Standard, SENTINEL.to_owned());
        let ((code_label, message_label, tab_stops), _) = replay.step(&[
            Event::Window(window::Event::Focused), Event::Window(window::Event::Resized(WORKSPACE_SIZE)),
            Event::Window(window::Event::RedrawRequested(Instant::now())),
        ], CURSOR, |ui, renderer| {
            let code = visible_label(ui, renderer, "Copy code block", 0.);
            // The earlier Copy message belongs to the user, above the assistant's code block.
            let message = visible_label(ui, renderer, "Copy message", code.y);
            let mut count = operation::focusable::count();
            ui.operate(renderer, &mut operation::black_box(&mut count));
            let Outcome::Some(count) = count.finish() else { unreachable!() };
            (code, message, count.total)
        });
        let code_focus = (0..=tab_stops).find_map(|_| replay.tab(Modifiers::empty()).filter(|b| b.contains(code_label.center())))
            .expect("Tab must reach the visible Copy code block control");
        replay.step(&chord("c", Modifiers::COMMAND), CURSOR, |_, _| ());
        replay.assert_copied(0, SENTINEL);
        let code_focused = replay.screenshot(&tokens.theme());
        replay.activate(CODE);

        let message_focus = replay.tab(Modifiers::empty()).filter(|b| b.contains(message_label.center()))
            .expect("Tab from the code block must reach the assistant's Copy message control");
        let message_focused = replay.screenshot(&tokens.theme());
        replay.activate(&reply);
        assert!(replay.tab(Modifiers::SHIFT).is_some_and(|b| b.contains(code_label.center())),
            "Shift+Tab must return from Copy message to Copy code block");
        replay.pointer_copy(code_label, CODE);
        replay.pointer_copy(message_label, &reply);

        // Compare only the target controls, with no mouse over either, so the assertion
        // measures the focus treatment rather than unrelated caret or hover pixels.
        for (name, bounds, pixels) in [("code", code_focus, &code_focused), ("message", message_focus, &message_focused)] {
            assert!(focus_is_drawn(&code_focused, &message_focused, bounds), "{} {name} needs a visible focus treatment", variant.as_str());
            if let Some(dir) = &capture {
                let file = fs::File::create(dir.join(format!("{}-{name}-focused.png", variant.as_str()))).unwrap();
                let size = physical_size();
                PngEncoder::new(file).write_image(pixels, size.width, size.height, ExtendedColorType::Rgba8).unwrap();
            }
        }
        assert_eq!(chat::draft_text(&replay.test.app, Some(&session)), DRAFT, "copy keys must not edit the composer");
        assert_eq!(replay.test.harness.seen().prompts, [PROMPT], "copy keys must not send the draft");
    }
}
