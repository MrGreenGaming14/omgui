use super::*;
use iced::event::Status;
use iced::keyboard::{Key, Modifiers};
use iced_test::selector::{Selector as _, is_focused};
use iced_test::simulator::{click, press_key, typewrite};
use omgui_bus::SessionId;
use omgui_contracts_harness::Answer;
use omgui_core::{NodeId, Value, answer};

struct ApprovalUi {
    test: TestApp,
    renderer: Renderer,
    cache: Cache,
    session: SessionId,
    decision: NodeId,
}

impl ApprovalUi {
    fn waiting(command: &str, allow_session: bool) -> Self {
        let mut test = workspace();
        let session = SessionId::from(test.session("Review the next command before it runs."));
        test.prompt("ask");
        test.until("the scripted harness is waiting for approval", decisions::focused);
        let active = test.app.sessions().active().unwrap();
        let decision = active.dom.iter().find(|n| n.is_waiting_approval()).unwrap().id;
        let writer = DomWriter::new(active.writer.as_deref().unwrap());
        if !allow_session {
            writer.set(decision, attr::OPTIONS, Value::List(vec![answer::ALLOW_ONCE.into(), answer::DENY.into()])).unwrap();
        }
        writer.set(decision, attr::TITLE, format!("Run {command}")).unwrap();
        writer.set_text(decision, command).unwrap();
        test.until("the command is shown by the approval", |app| {
            app.sessions().active().unwrap().dom.get(decision).is_some_and(|n| n.text == command)
        });

        test.app.shell.windows.main = Some(window::Id::unique());
        let mut ui = Self { test, renderer: tiny_skia(), cache: Cache::new(), session, decision };
        ui.events(&[Event::Window(window::Event::Focused), Event::Window(window::Event::Resized(WORKSPACE_SIZE)), redraw()]);
        let primary = ui.test.app.shell.keymap.platform().primary();
        ui.events(&chord("l", primary));
        ui
    }

    fn events(&mut self, events: &[Event]) -> Vec<Status> {
        self.events_at(events, mouse::Cursor::Unavailable)
    }

    fn events_at(&mut self, events: &[Event], cursor: mouse::Cursor) -> Vec<Status> {
        let (cache, _, statuses) = frame_with_cursor(
            &mut self.test, &mut self.renderer, std::mem::take(&mut self.cache), events, cursor,
        );
        self.cache = cache;
        statuses
    }

    fn press(&mut self, event: Event) -> Status { self.events(&[redraw(), event])[1] }
    fn digit(&mut self, n: &str) -> Status { self.press(press_key(Key::Character(n.into()), Some(n.into()))) }
    fn enter(&mut self) -> Status { self.press(press_key(Named::Enter, None)) }
    fn tab(&mut self, modifiers: Modifiers) {
        let Message::Key(event) = shortcut(Key::Named(Named::Tab), modifiers) else { unreachable!() };
        self.press(Event::Keyboard(event));
    }
    fn draft(&self) -> String { chat::draft_text(&self.test.app, Some(&self.session)) }

    fn focused_center(&mut self) -> iced::Point {
        use iced::advanced::widget::{Operation as _, operation::Outcome};
        let main = self.test.app.shell.windows.main.unwrap();
        let mut ui = UserInterface::build(self.test.app.view_window(main), WORKSPACE_SIZE, std::mem::take(&mut self.cache), &mut self.renderer);
        let mut focused = is_focused().find();
        ui.operate(&self.renderer, &mut operation::black_box(&mut focused));
        self.cache = ui.into_cache();
        let Outcome::Some(Some(target)) = focused.finish() else { panic!("the composer should have focus"); };
        target.visible_bounds().expect("the composer should be visible").center()
    }

    fn assert_waiting(&self) {
        assert!(self.test.harness.seen().answers.is_empty(), "the harness must not receive an answer yet");
        assert!(decisions::is_open(self.test.app.sessions().active().unwrap(), self.decision));
    }

    fn assert_answer(&mut self, value: &str, reason: Option<&str>) {
        self.enter(); // A second Enter must not send a second answer.
        let decision = self.decision;
        self.test.until("the harness records the approval answer", |app| {
            app.sessions().active().unwrap().dom.get(decision).is_some_and(|n| n.str_attr(attr::STATUS) == Some("answered"))
        });
        assert_eq!(self.test.harness.seen().answers, [(decision, Answer {
            values: vec![value.to_owned()], reason: reason.map(str::to_owned), by: self.test.app.services.node.key.clone(),
        })]);
    }

    fn capture(&mut self, path: &Path, variant: Variant, stage: &str) {
        let theme = builtin_tokens(variant).theme();
        let base = theme.base();
        let main = self.test.app.shell.windows.main.unwrap();
        let mut ui = UserInterface::build(self.test.app.view_window(main), WORKSPACE_SIZE, std::mem::take(&mut self.cache), &mut self.renderer);
        ui.draw(&mut self.renderer, &theme, &renderer::Style { text_color: base.text_color }, mouse::Cursor::Unavailable);
        self.cache = ui.into_cache();
        let size = Size::new(WORKSPACE_SIZE.width as u32, WORKSPACE_SIZE.height as u32);
        let pixels = self.renderer.screenshot(size, 1., base.background_color);
        let file = fs::File::create(path.join(format!("{}-approval-{stage}.png", variant.as_str()))).unwrap();
        PngEncoder::new(std::io::BufWriter::new(file)).write_image(&pixels, size.width, size.height, ExtendedColorType::Rgba8).unwrap();
    }
}

fn redraw() -> Event { Event::Window(window::Event::RedrawRequested(Instant::now())) }

#[test]
fn approval_keyboard_focus_and_answers() {
    let capture = env::var_os("OMGUI_APPROVAL_CAPTURE_DIR").map(PathBuf::from);
    if let Some(dir) = &capture { fs::create_dir_all(dir).unwrap(); }
    let variants = if capture.is_some() { &[Variant::Light, Variant::Dark][..] } else { &[Variant::Light][..] };
    for &variant in variants {
        set_active((*builtin_tokens(variant)).clone());
        let mut ui = ApprovalUi::waiting("pwd", true);
        assert_eq!(ui.digit("3"), Status::Captured);
        assert_eq!(ui.draft(), "3", "a focused composer still types digits");
        ui.assert_waiting();
        if let Some(dir) = &capture { ui.capture(dir, variant, "waiting"); }

        ui.tab(Modifiers::SHIFT);
        assert_eq!(ui.digit("1"), Status::Captured, "the approval choices own the digit after Shift+Tab");
        ui.assert_waiting();
        if let Some(dir) = &capture { ui.capture(dir, variant, "choice"); }
        assert_eq!(ui.enter(), Status::Captured);
        assert_eq!(ui.draft(), "3", "the approval keys never edit or send the draft");
        ui.assert_answer(answer::ALLOW_ONCE, None);
    }

    let mut ui = ApprovalUi::waiting("printf QA_APPROVAL", false);
    ui.tab(Modifiers::SHIFT);
    assert_eq!(ui.digit("3"), Status::Captured, "Deny stays on 3 without a session grant");
    ui.assert_waiting();

    ui.tab(Modifiers::SHIFT); // Leave a selected Deny to edit its reason instead.
    ui.enter();
    ui.assert_waiting();
    assert_eq!(ui.digit("1"), Status::Captured);
    ui.enter();
    ui.assert_waiting();
    assert!(ui.draft().is_empty(), "the digit was typed into the reason, not the composer");

    ui.tab(Modifiers::empty());
    assert_eq!(ui.enter(), Status::Captured);
    ui.assert_waiting(); // The earlier 3 must not survive leaving the choices.
    assert_eq!(ui.digit("3"), Status::Captured);
    assert_eq!(ui.enter(), Status::Captured);
    ui.assert_answer(answer::DENY, Some("1"));
}

#[test]
fn approval_clicking_back_into_composer_disarms_enter() {
    let mut ui = ApprovalUi::waiting("pwd", true);
    let composer = ui.focused_center();
    ui.tab(Modifiers::SHIFT);
    assert_eq!(ui.digit("1"), Status::Captured);
    ui.assert_waiting();

    ui.events_at(&click().collect::<Vec<_>>(), mouse::Cursor::Available(composer));
    ui.events(&typewrite("draft").collect::<Vec<_>>());
    assert_eq!(ui.draft(), "draft", "clicking back into the composer restores typing");
    assert_eq!(ui.enter(), Status::Captured);
    ui.assert_waiting();
    assert!(ui.draft().is_empty(), "Enter submits the composer draft, not the approval");
}
