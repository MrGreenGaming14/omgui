use super::*;
use crate::app::Lifecycle as _;
use futures::StreamExt;
use iced::advanced::input_method;
use iced::keyboard::key::Named;
use iced_test::selector::{Candidate, Target};
use omgui_contracts_harness::DraftAttachments;

fn widget_actions(
    task: iced::Task<Message>,
    ui: &mut UserInterface<'_, Message, iced::Theme, Renderer>,
    renderer: &Renderer,
) {
    let Some(mut stream) = iced_runtime::task::into_stream(task) else { return; };
    futures::executor::block_on(async {
        while let Some(action) = stream.next().await { apply_widget_action(action, ui, renderer); }
    });
}

fn apply_widget_action(
    action: iced_runtime::Action<Message>,
    ui: &mut UserInterface<'_, Message, iced::Theme, Renderer>,
    renderer: &Renderer,
) {
    use iced::advanced::widget::operation::Outcome;
    if let iced_runtime::Action::Widget(mut operation) = action {
        loop {
            ui.operate(renderer, operation.as_mut());
            match operation.finish() {
                Outcome::Chain(next) => operation = next,
                _ => break,
            }
        }
    }
}

fn shortcut(key: iced::keyboard::Key, modifiers: iced::keyboard::Modifiers) -> Message {
    use iced::keyboard::{Event, Location, key::{NativeCode, Physical}};
    Message::Key(Event::KeyPressed {
        modified_key: key.clone(), key, modifiers, repeat: false, text: None,
        physical_key: Physical::Unidentified(NativeCode::Unidentified), location: Location::Standard,
    })
}

#[test]
fn workspace_modal_shortcuts_never_type_behind_settings_or_usage() {
    use iced::keyboard::{Key, Modifiers};
    use shell_state::windows::{Msg as Window, SettingsTab};
    let mut test = workspace();
    let session = omgui_bus::SessionId::from(test.session("Scope the keyboard to the visible screen."));
    let size = Size::new(1280., 800.);
    let mut renderer = tiny_skia();
    test.send(Message::Shell(shell_state::Msg::Window(Window::OpenSettings(SettingsTab::General))));
    let task = test.app.update(shortcut(Key::Named(Named::Tab), Modifiers::empty()));
    let mut ui = UserInterface::build(shell::view(&test.app), size, Cache::new(), &mut renderer);
    widget_actions(task, &mut ui, &renderer);
    let mut messages = Vec::new();
    let typed = iced_test::simulator::typewrite("modal-leak").collect::<Vec<_>>();
    ui.update(&typed, mouse::Cursor::Unavailable, &mut renderer, &mut clipboard::Null, &mut messages);
    let cache = ui.into_cache();
    for msg in messages.drain(..) { test.send(msg); }
    assert!(test.app.shell.sidebar.query.is_empty(), "Tab must not reach session search from Settings");
    assert_eq!(chat::draft_text(&test.app, Some(&session)), "");

    test.send(Message::Shell(shell_state::Msg::Window(Window::OpenUsage)));
    let primary = test.app.shell.keymap.platform().primary();
    let task = test.app.update(shortcut(Key::Character("l".into()), primary));
    assert!(test.app.shell.windows.overlay.is_none(), "Usage must close before focusing the composer");
    let mut ui = UserInterface::build(shell::view(&test.app), size, cache, &mut renderer);
    widget_actions(task, &mut ui, &renderer);
    let typed = iced_test::simulator::typewrite("resumed draft").collect::<Vec<_>>();
    ui.update(&typed, mouse::Cursor::Unavailable, &mut renderer, &mut clipboard::Null, &mut messages);
    drop(ui);
    for msg in messages { test.send(msg); }
    assert_eq!(chat::draft_text(&test.app, Some(&session)), "resumed draft");
}

const WORKSPACE_SIZE: Size = Size::new(1600., 1000.);

fn frame(
    test: &mut TestApp, renderer: &mut Renderer, cache: Cache, events: &[Event],
) -> (Cache, Option<Id>, Vec<iced::event::Status>) {
    frame_at(test, renderer, cache, events, mouse::Cursor::Unavailable, |_| {})
}

fn frame_at(
    test: &mut TestApp, renderer: &mut Renderer, cache: Cache, events: &[Event],
    cursor: mouse::Cursor, mut observe: impl FnMut(&Message),
) -> (Cache, Option<Id>, Vec<iced::event::Status>) {
    use iced::advanced::widget::{Operation as _, operation::Outcome};
    use iced::event::Status;
    use iced_runtime::Action;
    let main = test.app.shell.windows.main.unwrap();
    let mut ui = UserInterface::build(test.app.view_window(main), WORKSPACE_SIZE, cache, renderer);
    let mut messages = Vec::new();
    let (state, statuses) = ui.update(events, cursor, renderer, &mut clipboard::Null, &mut messages);
    // Match the desktop subscriptions for window events and ignored key presses.
    messages.extend(events.iter().zip(&statuses).filter_map(|(event, status)| match (event, status) {
        (Event::Keyboard(event @ iced::keyboard::Event::KeyPressed { .. }), Status::Ignored) => Some(Message::Key(event.clone())),
        (Event::Window(event @ (window::Event::Focused | window::Event::Resized(_))), _) => Some(Message::Window(main, event.clone())),
        _ => None,
    }));
    let mut stale = matches!(state, iced_runtime::user_interface::State::Outdated);
    while stale || !messages.is_empty() {
        stale = false;
        let cache = ui.into_cache();
        let task = {
            let _entered = test.runtime.enter();
            iced::Task::batch(messages.drain(..).map(|message| {
                observe(&message);
                test.app.update(message)
            }))
        };
        ui = UserInterface::build(test.app.view_window(main), WORKSPACE_SIZE, cache, renderer);
        if let Some(mut stream) = iced_runtime::task::into_stream(task) {
            futures::executor::block_on(async {
                while let Some(action) = stream.next().await {
                    match action {
                        Action::Output(message) => messages.push(message),
                        Action::Window(iced_runtime::window::Action::GetSize(id, reply)) if id == main => {
                            reply.send(WORKSPACE_SIZE).expect("the window size request is still pending");
                        }
                        action => apply_widget_action(action, &mut ui, renderer),
                    }
                }
            });
        }
    }
    let mut focused = operation::focusable::find_focused();
    ui.operate(renderer, &mut operation::black_box(&mut focused));
    let id = if let Outcome::Some(id) = focused.finish() { Some(id) } else { None };
    (ui.into_cache(), id, statuses)
}

fn chord(key: &str, modifiers: iced::keyboard::Modifiers) -> [Event; 2] {
    let key = iced::keyboard::Key::Character(key.into());
    let Message::Key(pressed) = shortcut(key.clone(), modifiers) else { unreachable!() };
    [Event::Keyboard(pressed), iced_test::simulator::release_key(key)]
}

fn composer_typing(
    test: &mut TestApp, tab: &str, opened: impl FnOnce(&mut TestApp) -> Message, expected: &str,
) {
    use futures::FutureExt as _;
    use iced_test::simulator::typewrite;
    let session = test.app.sessions().active.clone().unwrap();
    let size = WORKSPACE_SIZE;
    let main = window::Id::unique();
    test.app.shell.windows.main = Some(main);
    let redraw = || Event::Window(window::Event::RedrawRequested(Instant::now()));
    let mut renderer = tiny_skia();
    let (cache, _, _) = frame(test, &mut renderer, Cache::new(), &[
        Event::Window(window::Event::Focused), Event::Window(window::Event::Resized(size)), redraw(),
    ]);
    let primary = test.app.shell.keymap.platform().primary();
    let (cache, _, _) = frame(test, &mut renderer, cache, &chord("l", primary));
    let send = |test: &mut TestApp, cache: Cache, renderer: &mut Renderer, message| {
        let _entered = test.runtime.enter();
        let task = test.app.update(message);
        let mut ui = UserInterface::build(test.app.view_window(main), size, cache, renderer);
        // Surfaces also start long-lived pixel/input streams. Only the immediate
        // widget actions affect focus before the next keyboard event.
        let mut remaining = iced_runtime::task::into_stream(task);
        let mut messages = Vec::new();
        if let Some(stream) = &mut remaining {
            while let Some(Some(action)) = stream.next().now_or_never() {
                match action {
                    iced_runtime::Action::Output(message) => messages.push(message),
                    action => apply_widget_action(action, &mut ui, renderer),
                }
            }
        }
        (ui.into_cache(), remaining, messages)
    };
    let type_keys = |test: &mut TestApp, cache: Cache, renderer: &mut Renderer, text: &str| {
        let events = std::iter::once(redraw()).chain(typewrite(text)).collect::<Vec<_>>();
        frame(test, renderer, cache, &events).0
    };
    let cache = type_keys(test, cache, &mut renderer, "keep");
    assert_eq!(chat::draft_text(&test.app, Some(&session)), "keep");

    let message = opened(test);
    let (cache, mut remaining, mut messages) = send(test, cache, &mut renderer, message);
    assert!(test.app.shell.tiles.rendered(tab), "{tab} should still open beside Chat");
    let cache = type_keys(test, cache, &mut renderer, "typing");
    if let Some(dir) = env::var_os("OMGUI_FOCUS_PROOF") {
        // Let browser frames arrive for the capture, after measuring typing.
        if let Some(stream) = &mut remaining {
            test.runtime.block_on(async {
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(350);
                while let Ok(Some(action)) = tokio::time::timeout_at(deadline, stream.next()).await {
                    if let iced_runtime::Action::Output(message) = action { messages.push(message); }
                }
            });
        }
        for message in messages { test.send(message); }
        let theme = theme::tokens().theme();
        let base = theme.base();
        let mut ui = UserInterface::build(test.app.view_window(main), size, cache, &mut renderer);
        let cursor = mouse::Cursor::Unavailable;
        ui.update(&[redraw()], cursor, &mut renderer, &mut clipboard::Null, &mut Vec::new());
        ui.draw(&mut renderer, &theme, &renderer::Style { text_color: base.text_color }, cursor);
        let rgba = renderer.screenshot(Size::new(1600, 1000), 1., base.background_color);
        let file = fs::File::create(PathBuf::from(dir).join(format!("{tab}.png"))).unwrap();
        PngEncoder::new(file).write_image(&rgba, 1600, 1000, ExtendedColorType::Rgba8).unwrap();
    }
    assert_eq!(chat::draft_text(&test.app, Some(&session)), expected);
}

#[test]
fn workspace_agent_surface_open_keeps_composer_typing() {
    use omgui_surfaces::{HubConfig, HubEvent, Origin, SurfaceHub};
    use omgui_ui_surfaces::surfaces::{self, StateAccess as _};
    let mut test = workspace();
    let owner = test.session("Preview the fixture.");
    composer_typing(&mut test, surfaces::TAB, |test| {
        let mut config = HubConfig::discover(&test.app.services.dirs.data.join("surfaces"));
        config.fonts = omgui_surfaces::docs::Fonts::none();
        let proof = env::var_os("OMGUI_FOCUS_PROOF").is_some();
        if !proof { config.browser = None; }
        let hub = SurfaceHub::new(config);
        test.app.surfaces_mut().hub = Some(hub.clone());
        let mut events = hub.events();
        let event = test.runtime.block_on(async {
            let origin = if proof {
                hub.open_browser("data:text/html,<title>Agent preview</title><h1>Agent preview</h1>", Some(owner)).await.unwrap();
                Origin::Browser
            } else {
                let path = test.dir.path().join("agent-preview.png");
                fs::write(&path, omgui_surfaces::pixels::RgbaImage::filled(4, 4, [1, 2, 3, 255]).to_png().unwrap()).unwrap();
                hub.open_document(&path, Some(owner)).await.unwrap();
                Origin::Document
            };
            let event = events.recv().await.unwrap();
            assert!(matches!(&event, HubEvent::Opened { origin: actual, .. } if *actual == origin));
            event
        });
        Message::from(surfaces::Msg::Hub(event))
    }, "keeptyping");
}

#[test]
fn workspace_remote_host_question_keeps_composer_typing() {
    use omgui_contracts_base::tools::{CallCtx, call};
    use omgui_remote::{AgentSocket, Endpoint, Host, REMOTE_BASH};
    use omgui_settings::app::RemoteHost;
    use omgui_ui_tools::tools::{self, StateAccess as _};

    let mut test = workspace();
    // An approval owned by another session is shown in Tools, not in the visible Chat.
    let owner = test.session("Check the fixture host.");
    test.session("Draft something else.");
    let service = test.app.tools().remote_service();
    service.hosts().replace_all([Host {
        name: "fixture".into(),
        target: Endpoint { alias: "fixture".into(), hostname: "fixture.invalid".into(), port: 22,
            user: "test".into(), agent: AgentSocket::Disabled },
        jumps: Vec::new(),
        entry: RemoteHost { host: "fixture.invalid".into(), user: None, port: None, proxy_jump: None,
            allowed_paths: Vec::new(), read_only: false, commands: true, auto_approve: false },
    }]);
    let app = test.app.services.application.clone();
    let mut changes = app.subscribe_host_prompts();
    let request = test.runtime.spawn(async move {
        call(&omgui_remote::tools(service), CallCtx { session_id: owner, ..Default::default() },
            REMOTE_BASH, serde_json::json!({"host": "fixture", "command": "pwd"})).await.unwrap()
    });
    composer_typing(&mut test, "tools", |test| {
        test.runtime.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(3), changes.changed()).await.unwrap().unwrap();
        });
        Message::from(tools::Msg::PromptsChanged)
    }, "keeptyping");
    test.runtime.block_on(async {
        let [prompt] = app.pending_host_prompts().try_into().ok().expect("one host question is pending");
        app.answer_host_prompt(prompt.id, omgui_core::answer::DENY).await.unwrap();
        assert!(request.await.unwrap().is_error, "the fixture command must never connect");
    });
}

#[test]
fn workspace_explicit_tab_opens_move_keyboard_focus() {
    for command in ["panel.agents", "tab.agents", "panel.reveal.agents"] {
        let mut test = workspace();
        test.session("Open the Agents panel.");
        composer_typing(&mut test, "agents", |_| Message::Run(command.into()), "keep");
    }
}

#[test]
fn workspace_escape_returns_typing_to_search_or_composer_after_palette() {
    use iced::event::Status;
    use iced::keyboard::Modifiers;
    use iced_test::simulator::{press_key, release_key, typewrite};

    let mut test = workspace();
    let session = test.session("Keep the typing target after cancelling.").into();
    let main = window::Id::unique();
    test.app.shell.windows.main = Some(main);
    let mut renderer = tiny_skia();
    let redraw = || Event::Window(window::Event::RedrawRequested(std::time::Instant::now()));
    let (mut cache, _, _) = frame(&mut test, &mut renderer, Cache::new(), &[
        Event::Window(window::Event::Focused), Event::Window(window::Event::Resized(WORKSPACE_SIZE)), redraw(),
    ]);
    let primary = test.app.shell.keymap.platform().primary();
    for (key, modifiers, seed) in [("f", primary | Modifiers::SHIFT, "station"), ("l", primary, "beforeprobe")] {
        let (focused, _, _) = frame(&mut test, &mut renderer, cache, &chord(key, modifiers));
        let events = std::iter::once(redraw()).chain(typewrite(seed)).collect::<Vec<_>>();
        let (seeded, before, _) = frame(&mut test, &mut renderer, focused, &events);
        let before = before.expect("the shortcut and typing leave the field focused");
        if key == "f" {
            assert_eq!(before, Id::new(shell_state::sidebar::SEARCH_ID));
            assert_eq!(test.app.shell.sidebar.query, seed);
        } else {
            assert_eq!(chat::draft_text(&test.app, Some(&session)), seed);
        }

        let (opened, palette_focus, _) = frame(&mut test, &mut renderer, seeded, &chord("k", primary));
        assert!(test.app.shell.palette.is_open());
        assert_ne!(palette_focus.expect("the palette has its own focus"), before);
        let (closed, after, statuses) = frame(
            &mut test, &mut renderer, opened, &[redraw(), press_key(Named::Escape, None), release_key(Named::Escape)],
        );
        assert_eq!(statuses[1], Status::Captured, "Escape must not also reach the workspace");
        assert!(!test.app.shell.palette.is_open(), "one Escape closes the palette");
        let events = std::iter::once(redraw()).chain(typewrite("focusprobe")).collect::<Vec<_>>();
        (cache, _, _) = frame(&mut test, &mut renderer, closed, &events);
        if key == "f" {
            assert_eq!(test.app.shell.sidebar.query, "stationfocusprobe");
        } else {
            assert_eq!(chat::draft_text(&test.app, Some(&session)), "beforeprobefocusprobe");
        }
        assert_eq!(after, Some(before), "the focused field should survive one Escape");
    }
}

#[test]
fn workspace_markdown_links_open_by_keyboard_and_mouse() {
    use iced::advanced::widget::{Operation as _, operation::Outcome};
    use iced::keyboard::{Key, Modifiers};
    use iced_test::{Selector as _, simulator::release_key};
    use omgui_ui_surfaces::editor;

    const REPLY: &str = "[Orchard notes](orchard.txt) [Harbor plan](harbor.txt)";
    const DRAFT: &str = "Keep this unsent.";
    const APPEND: &str = " More streamed text.";
    const REPLACEMENT: &str = "[Orchard notes](harbor.txt) [Harbor plan](orchard.txt) More streamed text.";
    let capture = env::var_os("OMGUI_CHAT_LINK_FOCUS_CAPTURE_DIR").map(PathBuf::from);
    if let Some(dir) = &capture { fs::create_dir_all(dir).unwrap(); }
    let tap = |key, modifiers| {
        let key = Key::Named(key);
        let Message::Key(mut pressed) = shortcut(key.clone(), modifiers) else { unreachable!() };
        if let iced::keyboard::Event::KeyPressed { key: Key::Named(Named::Space), text, .. } = &mut pressed {
            *text = Some(" ".into());
        }
        [Event::Keyboard(pressed), release_key(key)]
    };
    let tab = tap(Named::Tab, Modifiers::empty());
    let shift_tab = tap(Named::Tab, Modifiers::SHIFT);
    let redraw = || Event::Window(window::Event::RedrawRequested(Instant::now()));
    let [press_enter, release_enter] = tap(Named::Enter, Modifiers::empty());
    let reject_link_or_submit = |message: &Message| {
        assert!(!matches!(message.feature::<chat::Msg>(),
            Some(chat::Msg::Transcript(_, chat::transcript::Message::Link(_))
                | chat::Msg::Composer(_, chat::composer::Message::Submit))),
            "unexpected link activation or composer submit");
    };
    let mut renderer = tiny_skia();

    for variant in [Variant::Light, Variant::Dark] {
        let mut test = workspace();
        let tabs = ["orchard.txt", "harbor.txt"].map(|name| {
            let path = test.dir.path().join(name);
            fs::write(&path, format!("Contents of {name}.\n")).unwrap();
            editor::tab_id(&omgui_util::fs::canonicalize(path).unwrap())
        });
        test.session("Review both files.");
        let session = test.app.sessions().active.clone().unwrap();
        let reply = {
            let s = test.app.sessions().active().unwrap();
            let writer = DomWriter::new(s.writer.as_deref().unwrap());
            writer.set(s.dom.root().unwrap().id, attr::CWD, test.dir.path().to_str().unwrap()).unwrap();
            let turn = sessions::turns(&s.dom).last().unwrap().id;
            let reply = s.dom.children_of_kind(turn, K::Message).last().unwrap().id;
            writer.set_text(reply, REPLY).unwrap();
            reply
        };
        test.until("the Markdown reply appears in Chat", |app| {
            app.sessions().active().unwrap().dom.get(reply).is_some_and(|n| n.text == REPLY)
        });
        let append_text = format!("{REPLY}{APPEND}");
        let update_reply = |test: &mut TestApp, text: &str, append: bool| {
            let s = test.app.sessions().active().unwrap();
            let writer = DomWriter::new(s.writer.as_deref().unwrap());
            let expected = if append {
                writer.append(reply, text).unwrap();
                append_text.as_str()
            } else {
                writer.set_text(reply, text).unwrap();
                text
            };
            test.until("the updated Markdown reply appears in Chat", |app| {
                app.sessions().active().unwrap().dom.get(reply).is_some_and(|n| n.text == expected)
            });
        };
        drop(chat::unsent(&mut test.app, Some(&session), DRAFT));
        let tokens = builtin_tokens(variant);
        set_active((*tokens).clone());
        test.app.shell.theme = tokens.theme();
        let main = window::Id::unique();
        test.app.shell.windows.main = Some(main);

        let start = |test: &mut TestApp, renderer: &mut Renderer| {
            let (cache, _, _) = frame(test, renderer, Cache::new(), &[
                Event::Window(window::Event::Focused), Event::Window(window::Event::Resized(WORKSPACE_SIZE)), redraw(),
            ]);
            let mut ui = UserInterface::build(test.app.view_window(main), WORKSPACE_SIZE, cache, renderer);
            let mut bounds = |label: &str| {
                let mut find = iced_test::Selector::find(label);
                ui.operate(renderer, &mut operation::black_box(&mut find));
                let Outcome::Some(Some(target)) = find.finish() else { panic!("missing prose link {label}") };
                target.visible_bounds().expect("the prose link is visible")
            };
            let first = bounds("Orchard notes");
            bounds("Harbor plan");
            (ui.into_cache(), first)
        };
        let reach_prose = |test: &mut TestApp, renderer: &mut Renderer, mut cache: Cache, prose: iced::Rectangle| {
            // Follow ordinary traversal without pinning how many outer shell controls precede Chat.
            for _ in 0..32 {
                let (next, focused, _) = frame(test, renderer, cache, &tab);
                cache = next;
                if let Some(id) = focused {
                    let mut ui = UserInterface::build(test.app.view_window(main), WORKSPACE_SIZE, cache, renderer);
                    let mut find = id.clone().find();
                    ui.operate(renderer, &mut operation::black_box(&mut find));
                    cache = ui.into_cache();
                    if let Outcome::Some(Some(target)) = find.finish()
                        && target.visible_bounds().is_some_and(|bounds| bounds.intersects(&prose))
                    {
                        return (cache, id);
                    }
                }
            }
            panic!("Tab never reached a visible prose link in {}", variant.as_str());
        };
        let physical = Size::new(WORKSPACE_SIZE.width as u32, WORKSPACE_SIZE.height as u32);
        let draw = |test: &TestApp, renderer: &mut Renderer, cache: Cache| {
            let mut ui = UserInterface::build(test.app.view_window(main), WORKSPACE_SIZE, cache, renderer);
            let theme = &test.app.shell.theme;
            let base = theme.base();
            ui.draw(renderer, theme, &renderer::Style { text_color: base.text_color }, mouse::Cursor::Unavailable);
            (ui.into_cache(), renderer.screenshot(physical, 1., base.background_color))
        };
        let activate = |test: &mut TestApp, renderer: &mut Renderer, cache, cursor, events: &[Event], target: usize| {
            let mut activations = 0;
            let _ = frame_at(test, renderer, cache, events, cursor, |message| match message.feature::<chat::Msg>() {
                Some(chat::Msg::Transcript(_, chat::transcript::Message::Link(_))) => activations += 1,
                Some(chat::Msg::Composer(_, chat::composer::Message::Submit)) => panic!("link input submitted the composer"),
                _ => {}
            });
            let tiles = &test.app.shell.tiles;
            assert_eq!(activations, 1, "one input gesture should open exactly one link");
            assert!(tiles.rendered(&tabs[target]), "the intended file should be open: {}", tabs[target]);
            assert!(!tiles.holds(&tabs[1 - target]), "the other file should stay closed");
            assert_eq!(chat::draft_text(&test.app, Some(&session)), DRAFT);
            let (pane, index) = tiles.find(&tabs[target]).unwrap();
            test.send(Message::Shell(shell_state::Msg::Tiles(shell_state::tiles::Msg::Close(pane, index))));
        };

        let (cache, prose) = start(&mut test, &mut renderer);
        let (cache, first) = reach_prose(&mut test, &mut renderer, cache, prose);
        let (cache, first_image) = draw(&test, &mut renderer, cache);
        let (cache, second, _) = frame(&mut test, &mut renderer, cache, &tab);
        assert_ne!(second.as_ref(), Some(&first), "forward Tab should leave the first link");
        let (cache, second_image) = draw(&test, &mut renderer, cache);
        let stride = physical.width as usize * 4;
        let left = (prose.x - 4.).floor().max(0.) as usize * 4;
        let right = (prose.x + prose.width + 4.).ceil().min(WORKSPACE_SIZE.width) as usize * 4;
        let top = (prose.y - 4.).floor().max(0.) as usize;
        let bottom = (prose.y + prose.height + 4.).ceil().min(WORKSPACE_SIZE.height) as usize;
        let changed: usize = (top..bottom).map(|y| {
            let range = y * stride + left..y * stride + right;
            first_image[range.clone()].chunks_exact(4).zip(second_image[range].chunks_exact(4))
                .filter(|(first, second)| first != second).count()
        }).sum();
        assert!(changed >= 8, "moving link focus should visibly change the prose in {}", variant.as_str());
        if let Some(dir) = &capture {
            let file = fs::File::create(dir.join(format!("chat-link-focus-{}.png", variant.as_str()))).unwrap();
            PngEncoder::new(file).write_image(&first_image, physical.width, physical.height, ExtendedColorType::Rgba8).unwrap();
        }
        let (cache, back, _) = frame(&mut test, &mut renderer, cache, &shift_tab);
        assert_eq!(back.as_ref(), Some(&first), "Shift+Tab should return to the first link");
        let (cache, _, statuses) = frame_at(&mut test, &mut renderer, cache, std::slice::from_ref(&press_enter),
            mouse::Cursor::Unavailable, reject_link_or_submit);
        assert_eq!(statuses, [iced::event::Status::Captured], "the visible link should arm on Enter press");
        update_reply(&mut test, APPEND, true);
        let (cache, focused, _) = frame(&mut test, &mut renderer, cache, &[redraw()]);
        assert_eq!(focused, Some(first), "appending prose should preserve link focus");
        activate(&mut test, &mut renderer, cache, mouse::Cursor::Unavailable, std::slice::from_ref(&release_enter), 0);

        let (cache, prose) = start(&mut test, &mut renderer);
        let (cache, _) = reach_prose(&mut test, &mut renderer, cache, prose);
        let (cache, _, _) = frame(&mut test, &mut renderer, cache, &tab);
        activate(&mut test, &mut renderer, cache, mouse::Cursor::Unavailable, &tap(Named::Space, Modifiers::empty()), 1);

        let (cache, prose) = start(&mut test, &mut renderer);
        // The first link starts the paragraph, so this lands on it even when the text operation
        // reports the whole paragraph's bounds.
        let cursor = mouse::Cursor::Available(iced::Point::new(prose.x + 5., prose.center().y));
        activate(&mut test, &mut renderer, cache, cursor, &[
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
        ], 0);

        let (cache, prose) = start(&mut test, &mut renderer);
        let primary = test.app.shell.keymap.platform().primary();
        let (cache, editor, _) = frame(&mut test, &mut renderer, cache, &chord("l", primary));
        let editor = editor.expect("Ctrl+L focuses the composer editor");
        let (cache, _) = reach_prose(&mut test, &mut renderer, cache, prose);
        let mut ui = UserInterface::build(test.app.view_window(main), WORKSPACE_SIZE, cache, &mut renderer);
        let mut find = editor.clone().find();
        ui.operate(&mut renderer, &mut operation::black_box(&mut find));
        let Outcome::Some(Some(target)) = find.finish() else { panic!("composer editor is not visible") };
        let cursor = mouse::Cursor::Available(target.visible_bounds().unwrap().center());
        let cache = ui.into_cache();
        let (cache, focused, _) = frame_at(&mut test, &mut renderer, cache, &[
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
        ], cursor, |_| {});
        assert_eq!(focused, Some(editor), "pressing the editor releases the link's focus");
        frame_at(&mut test, &mut renderer, cache, &tap(Named::Space, Modifiers::empty()), cursor, reject_link_or_submit);
        assert_eq!(chat::draft_text(&test.app, Some(&session)), format!("{DRAFT} "));

        let (cache, prose) = start(&mut test, &mut renderer);
        let (cache, first) = reach_prose(&mut test, &mut renderer, cache, prose);
        let (cache, _, statuses) = frame_at(&mut test, &mut renderer, cache, std::slice::from_ref(&press_enter),
            mouse::Cursor::Unavailable, reject_link_or_submit);
        assert_eq!(statuses, [iced::event::Status::Captured], "arm the link before replacing its target");
        update_reply(&mut test, REPLACEMENT, false);
        let (_, focused, _) = frame_at(&mut test, &mut renderer, cache, std::slice::from_ref(&release_enter),
            mouse::Cursor::Unavailable, reject_link_or_submit);
        assert_ne!(focused, Some(first), "a replacement destination is not the old focus stop");
        assert!(tabs.iter().all(|tab| !test.app.shell.tiles.holds(tab)), "neither destination should open on release");
        assert_eq!(chat::draft_text(&test.app, Some(&session)), format!("{DRAFT} "));
    }
}

#[test]
fn workspace_opening_agents_reveals_its_tab_label_and_close_control() {
    use iced::advanced::widget::Operation as _;
    use iced::advanced::widget::operation::Outcome;
    use iced_test::Selector as _;
    use iced_test::selector::Bounded as _;
    let mut test = workspace();
    test.app.profiles_mut().profile.chat_first = false;
    let stack = |tabs: &[&str]| Tile::Stack { tabs: tabs.iter().map(|&tab| tab.to_owned()).collect(), active: 0 };
    let main = Tile::Split { split: Axis::Row, ratio: 0.76,
        a: Box::new(stack(&["chat"])), b: Box::new(stack(&["diff", "files", "terminal", "tools"])) };
    test.app.shell.tiles = Tiles::from_layout(&Layout { main, hidden: Vec::new(), windows: Vec::new() });
    let size = Size::new(1280., 800.);
    let mut renderer = tiny_skia();
    let frame = Event::Window(window::Event::RedrawRequested(std::time::Instant::now()));
    let mut messages = Vec::new();
    let mut ui = UserInterface::build(shell::view(&test.app), size, Cache::new(), &mut renderer);
    ui.update(&[frame.clone()], mouse::Cursor::Unavailable, &mut renderer, &mut clipboard::Null, &mut messages);
    let cache = ui.into_cache();
    for msg in messages.drain(..) { test.send(msg); }
    test.command("panel.agents");
    let mut ui = UserInterface::build(shell::view(&test.app), size, cache, &mut renderer);
    ui.update(&[frame], mouse::Cursor::Unavailable, &mut renderer, &mut clipboard::Null, &mut messages);
    let mut label = iced_test::Selector::find("Live Agents");
    ui.operate(&renderer, &mut operation::black_box(&mut label));
    let Outcome::Some(Some(label)) = label.finish() else { panic!("selected tab should be in the strip") };
    assert!(label.visible_bounds().is_none(), "the newly appended Agents label starts clipped");
    let mut cache = ui.into_cache();
    for message in messages {
        let task = test.app.update(message);
        let mut ui = UserInterface::build(shell::view(&test.app), size, cache, &mut renderer);
        widget_actions(task, &mut ui, &renderer);
        cache = ui.into_cache();
    }
    let (pane, _) = test.app.shell.tiles.find("agents").unwrap();
    let mut ui = UserInterface::build(shell::view(&test.app), size, cache, &mut renderer);
    let mut tab_and_close = Id::from(format!("omgui-tiles-pill-{pane:?}-agents-group")).find();
    ui.operate(&renderer, &mut operation::black_box(&mut tab_and_close));
    let Outcome::Some(Some(group)) = tab_and_close.finish() else { panic!("selected tab should be in the strip") };
    assert!(group.visible_bounds().is_some_and(|visible| visible.width >= group.bounds().width - 0.5));
}

#[test]
fn pinned_chat_compares_two_live_sessions_and_keeps_input_and_decisions_separate() {
    use iced::keyboard::{Key, Modifiers};
    use iced_test::selector::Bounded as _;
    use omgui_ui_core::shell::tiles::SESSION_CHAT_PREFIX;
    let mut test = workspace();
    let orchard = test.session("Review the orchard plan.");
    let harbor = test.session("Review the harbor notes.");
    for (id, title) in [(&orchard, "Orchard"), (&harbor, "Harbor")] {
        let session = test.app.sessions().get(id).unwrap();
        DomWriter::new(session.writer.as_deref().unwrap()).set(session.dom.root().unwrap().id, attr::TITLE, title).unwrap();
        test.until("the sidebar title differs from the visible transcript", |app| {
            app.sessions().summary(id).is_some_and(|summary| summary.title == title)
        });
    }
    let orchard_tile = format!("{SESSION_CHAT_PREFIX}{orchard}");
    let size = Size::new(1600., 1000.);
    let mut renderer = tiny_skia();
    let run = |test: &mut TestApp, renderer: &mut Renderer, cache: Cache, message: Message| {
        let task = test.app.update(message);
        let mut ui = UserInterface::build(shell::view(&test.app), size, cache, renderer);
        widget_actions(task, &mut ui, renderer);
        ui.into_cache()
    };
    let cache = run(&mut test, &mut renderer, Cache::new(), Message::Run("composer.focus".into()));
    let cache = run(&mut test, &mut renderer, cache, Message::Run("palette.toggle".into()));
    use shell_state::palette::Message as Palette;
    test.send(Message::Shell(shell_state::Msg::Palette(Palette::QueryChanged("open chat for orchard".into()))));
    let cache = run(&mut test, &mut renderer, cache, Message::Shell(shell_state::Msg::Palette(Palette::Submit)));
    assert!(test.app.sessions().is_active(&harbor));
    let orchard_pane = test.app.shell.tiles.find(&orchard_tile).unwrap().0;
    let harbor_pane = test.app.shell.tiles.find("chat").unwrap().0;
    assert_ne!(orchard_pane, harbor_pane);
    {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, shell::view(&test.app));
        let orchard = ui.find("Review the orchard plan.").unwrap().visible_bounds().unwrap();
        let harbor = ui.find("Review the harbor notes.").unwrap().visible_bounds().unwrap();
        assert!(harbor.x + harbor.width < orchard.x, "the open chats show different sessions side by side");
    }

    let input = |test: &mut TestApp, renderer: &mut Renderer, cache: Cache, events: &[Event]| {
        let mut ui = UserInterface::build(shell::view(&test.app), size, cache, renderer);
        let mut messages = Vec::new();
        ui.update(events, mouse::Cursor::Unavailable, renderer, &mut clipboard::Null, &mut messages);
        let cache = ui.into_cache();
        for msg in messages { test.send(msg); }
        cache
    };
    let typed = iced_test::simulator::typewrite("ask").collect::<Vec<_>>();
    let cache = input(&mut test, &mut renderer, cache, &typed);
    assert_eq!(chat::draft_text(&test.app, Some(&orchard.as_str().into())), "ask");
    assert_eq!(chat::draft_text(&test.app, Some(&harbor.as_str().into())), "");

    let cache = run(&mut test, &mut renderer, cache, Message::Run("tile.focus.left".into()));
    let cache = input(&mut test, &mut renderer, cache, &typed);
    assert_eq!(chat::draft_text(&test.app, Some(&harbor.as_str().into())), "ask");
    let enter = iced_test::simulator::tap_key(Key::Named(Named::Enter), None).collect::<Vec<_>>();
    let cache = input(&mut test, &mut renderer, cache, &enter);
    let cache = run(&mut test, &mut renderer, cache, Message::Run("tile.focus.right".into()));
    input(&mut test, &mut renderer, cache, &enter);
    let status = |app: &App, id: &str| app.sessions().get(id).and_then(|s| sessions::turn_status(&s.dom));
    test.until("both turns are live and waiting", |app| status(app, &orchard) == Some("Waiting") && status(app, &harbor) == Some("Waiting"));

    test.key(Key::Named(Named::Escape), Modifiers::empty());
    test.until("Escape dismisses the pinned chat's approval", |app| status(app, &orchard) != Some("Waiting"));
    assert_eq!(status(&test.app, &harbor), Some("Waiting"));
    assert!(test.app.sessions().is_active(&harbor));
    let layout = test.app.shell.tiles.to_layout(shell_state::tiles::is_editor_tab);
    let restored = shell::windows::apply_layout(&mut test.app, &layout);
    test.run(restored);
    assert!(test.app.shell.tiles.rendered(&orchard_tile));
    assert!(test.app.sessions().is_active(&harbor));
}

#[test]
fn compact_editor_commits_ime_and_sends_the_attachment_on_the_original_session() {
    let mut test = populated();
    let waiting = test.app.sessions().active.clone().unwrap();
    let other = test.app.sessions().rows().find(|s| s.title == "Release checklist").unwrap().id.clone();
    test.send(Message::Shell(shell_state::Msg::OpenRecent(other.clone())));
    let size = Size::new(620., 740.);
    let focus = |c: Candidate<'_>| match c {
        Candidate::Focusable { bounds, .. } if bounds.y > size.height / 2. => Some(Target::from(c)),
        _ => None,
    };
    test.send(Message::from(chat::Msg::Composing(true)));
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, shell::view(&test.app));
    ui.click(focus).unwrap();
    ui.simulate([Event::InputMethod(input_method::Event::Opened), Event::InputMethod(input_method::Event::Preedit("に".into(), None))]);
    ui.tap_key(Named::Enter);
    ui.simulate([Event::InputMethod(input_method::Event::Commit("日本語".into())), Event::InputMethod(input_method::Event::Closed)]);
    for msg in ui.into_messages().collect::<Vec<_>>() { test.send(msg); }
    test.send(Message::from(chat::Msg::Composing(false)));
    let key = test.app.sessions().active.clone();
    assert_eq!(chat::draft_text(&test.app, key.as_ref()), "日本語");
    let file = test.app.services.dirs.data.join("review notes.txt");
    fs::write(&file, "Review spacing").unwrap();
    let task = chat::file_dropped(&mut test.app, file.clone());
    test.run(task);
    let attachment = "review notes.txt";
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, shell::view(&test.app));
    assert!(ui.find(attachment).is_ok(), "the dropped file is attached to the draft");
    drop(ui);
    test.send(Message::Shell(shell_state::Msg::OpenRecent(waiting.to_string())));
    assert_eq!(chat::draft_text(&test.app, Some(&waiting)), "");
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, shell::view(&test.app));
    assert!(ui.find(attachment).is_err(), "the file does not follow a session switch");
    drop(ui);
    test.send(Message::Shell(shell_state::Msg::OpenRecent(other)));
    assert_eq!(chat::draft_text(&test.app, key.as_ref()), "日本語");
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, shell::view(&test.app));
    assert!(ui.find(attachment).is_ok(), "returning to the original draft restores its attachment");
    ui.click(focus).unwrap();
    ui.tap_key(Named::Enter);
    for msg in ui.into_messages().collect::<Vec<_>>() { test.send(msg); }
    test.until("the committed text and selected file reach the same journal", |app| app.sessions().active().unwrap().dom.iter()
        .any(|n| n.is_user_message() && n.text == "日本語" && DraftAttachments::from_message(n).unwrap().files.iter().any(|p| Path::new(p) == file)));

    let s = test.app.sessions().active().unwrap();
    let sink = s.writer.clone().unwrap();
    let w = DomWriter::new(sink.as_ref());
    let turn = w.insert(s.dom.root().unwrap().id, K::Turn, [(attr::STATUS, "running")], "").unwrap();
    let msg = w.insert(turn, K::Message, [(attr::ROLE, "assistant"), (attr::STATUS, "streaming")], "").unwrap();
    for (chunk, visible) in [("Spacing", "Spacing"), (" checked.", "Spacing checked.")] {
        w.append(msg, chunk).unwrap();
        test.until("a streamed patch arrives", |app| app.sessions().active().unwrap().dom.get(msg).is_some_and(|n| n.text == visible));
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, shell::view(&test.app));
        assert!(ui.find(visible).is_ok(), "the reply updates before the turn ends");
    }
    w.close(turn, "done").unwrap();
}

#[test]
fn long_session_scrolls_back_to_earlier_messages_on_a_narrow_screen() {
    let mut test = populated();
    let id = test.session("Read the work log.");
    let s = test.app.sessions().get(&id).unwrap();
    let turn = sessions::turns(&s.dom).last().unwrap().id;
    let writer = s.writer.clone().unwrap();
    const ROWS: usize = 384;
    writer.commit_batch_if_revision(writer.seq(), (0..ROWS).map(|n| Draft::insert(turn, K::Message, [(attr::ROLE, "system")], format!("Entry {n}")))).unwrap();
    test.until("all log entries arrive", |app| app.sessions().get(&id).unwrap().dom.seq() == writer.seq());
    let size = Size::new(620., 740.);
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, shell::view(&test.app));
    let last = format!("Entry {}", ROWS - 1);
    assert!(ui.find(last.as_str()).is_ok(), "follow mode builds the latest rows");
    assert!(ui.find("Entry 0").is_err(), "earlier rows are virtualized");
    ui.point_at(iced::Point::new(size.width / 2., size.height / 3.));
    let wheel = |y| Event::Mouse(mouse::Event::WheelScrolled { delta: mouse::ScrollDelta::Pixels { x: 0., y } });
    ui.simulate([wheel(-100_000.), wheel(100_000.)]);
    for msg in ui.into_messages().collect::<Vec<_>>() { test.send(msg); }
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, shell::view(&test.app));
    assert!(ui.find("Entry 0").is_ok(), "scrolling up exposes earlier rows");
    assert!(ui.find(last.as_str()).is_err());
    assert!(ui.find("Jump to latest ↓").is_ok());
}

/// Match the webview spike's 18 completed turns and 16 streamed updates. Measure layout,
/// not journal delivery, the test subscription pump, glyph rasterization or presentation.
#[test]
#[ignore = "renderer comparison measurement"]
fn streamed_workspace_layout_sample() {
    let mut test = workspace();
    test.session("Compare spacing in both themes.");
    let s = test.app.sessions().active().unwrap();
    let root = s.dom.root().unwrap().id;
    let sink = s.writer.clone().unwrap();
    let w = DomWriter::new(sink.as_ref());
    for n in 1..18 {
        let turn = w.insert(root, K::Turn, [(attr::STATUS, "done")], "").unwrap();
        w.insert(turn, K::Message, [(attr::ROLE, "user")], format!("Review section {n}.")).unwrap();
        w.insert(turn, K::Message, [(attr::ROLE, "assistant")], format!("Section {n} uses neutral colors and the standard type scale.")).unwrap();
    }
    let turn = w.insert(root, K::Turn, [(attr::STATUS, "running")], "").unwrap();
    w.insert(turn, K::Message, [(attr::ROLE, "user")], "Summarize the review.").unwrap();
    let msg = w.insert(turn, K::Message, [(attr::ROLE, "assistant"), (attr::STATUS, "streaming")], "").unwrap();
    test.until("history is visible", |app| app.sessions().active().unwrap().dom.seq() == sink.seq());
    let size = Size::new(1280., 800.);
    let mut renderer = tiny_skia();
    let mut cache = UserInterface::build(shell::view(&test.app), size, Cache::default(), &mut renderer).into_cache();
    let chunk = "The renderer preserves the workspace hierarchy, including the sidebar, transcript, pinned composer and separate inspector. ";
    let mut times = Vec::new();
    for _ in 0..16 {
        w.append(msg, chunk).unwrap();
        test.until("the rendered state receives the next chunk", |app| app.sessions().active().unwrap().dom.seq() == sink.seq());
        let start = std::time::Instant::now();
        let ui = UserInterface::build(shell::view(&test.app), size, cache, &mut renderer);
        times.push(start.elapsed().as_micros());
        cache = ui.into_cache();
    }
    times.sort_unstable();
    eprintln!("iced: 18 turns, 16 × {}-byte updates, 1280×800; view + layout (no paint): p50={} µs, p95={} µs", chunk.len(), times[7], times[15]);
}
