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
    use iced::advanced::widget::{Operation as _, operation::Outcome};
    use iced::event::Status;
    use iced_runtime::Action;
    let main = test.app.shell.windows.main.unwrap();
    let mut ui = UserInterface::build(test.app.view_window(main), WORKSPACE_SIZE, cache, renderer);
    let mut messages = Vec::new();
    let (state, statuses) = ui.update(events, mouse::Cursor::Unavailable, renderer, &mut clipboard::Null, &mut messages);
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
            iced::Task::batch(messages.drain(..).map(|message| test.app.update(message)))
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

const SHELL_OUTPUT_SIZE: Size = Size::new(960., 860.);
const COPY_FULL_OUTPUT: &str = "Copy full output";

fn select_shell_output_tile(test: &mut TestApp, tab: &str) {
    test.app.shell.tiles = Tiles::from_layout(&Layout {
        main: Tile::Stack { tabs: vec![tab.into()], active: 0 }, hidden: vec![], windows: vec![],
    });
}

fn shell_output_ui(app: &App) -> iced_test::Simulator<'_, Message> {
    iced_test::Simulator::with_size(iced::Settings::default(), SHELL_OUTPUT_SIZE, shell::view(app))
}

fn clipboard_write(test: &mut TestApp, mut pending: Vec<Message>) -> Option<String> {
    use iced_runtime::{Action, clipboard::Action as ClipboardAction};
    let mut copied = None;
    while let Some(msg) = pending.pop() {
        let task = {
            let _entered = test.runtime.enter();
            test.app.update(msg)
        };
        let Some(mut stream) = iced_runtime::task::into_stream(task) else { continue };
        test.runtime.block_on(async {
            while let Some(action) = stream.next().await {
                match action {
                    Action::Output(msg) => pending.push(msg),
                    Action::Clipboard(ClipboardAction::Write { contents, .. }) => {
                        assert!(copied.replace(contents).is_none(), "one copy request writes once");
                    }
                    _ => {}
                }
            }
        });
    }
    copied
}

fn assert_shell_output_preview_only(test: &mut TestApp, result: omgui_core::NodeId, job: omgui_core::NodeId, chat_folds: &[&str]) {
    use omgui_ui_panels::panels::agents;

    let session = test.app.sessions().active.clone().unwrap();
    for (tab, folds, copy) in [
        ("chat", chat_folds, Message::from(chat::Msg::Transcript(Some(session.clone()), chat::transcript::Message::CopyShellOutput(result)))),
        ("jobs", &["Expand"], Message::from(agents::Msg::CopyShellOutput(session, job))),
    ] {
        select_shell_output_tile(test, tab);
        for fold in folds {
            let mut ui = shell_output_ui(&test.app);
            ui.click(*fold).unwrap();
            for message in ui.into_messages().collect::<Vec<_>>() { test.send(message); }
        }
        {
            let mut ui = shell_output_ui(&test.app);
            if tab == "chat" {
                assert!(ui.find("Result").is_ok());
                assert!(ui.find(|candidate: Candidate<'_>| match candidate {
                    Candidate::Text { content, .. } if content.starts_with("… ") && content.ends_with(" more") => Some(()),
                    _ => None,
                }).is_ok(), "the expanded Chat result is clipped");
            } else {
                assert!(ui.find("Show all 240 lines").is_ok(), "the expanded Jobs excerpt is clipped");
            }
            assert!(ui.find(COPY_FULL_OUTPUT).is_err(), "{tab} must not offer to copy a preview");
        }
        test.app.shell.notice = None;
        assert!(clipboard_write(test, vec![copy]).is_none(), "{tab} must not copy preview text or a file named by it");
        assert_eq!(test.app.shell.notice.as_deref(), Some("Can't copy full output: Complete command output is unavailable"),
            "{tab} must explain that complete output is unavailable");
    }
}

#[test]
fn shell_output_reopened_legacy_journal_does_not_copy_previews() {
    use omgui_core::schema::native_attr;

    let mut test = workspace();
    let id = test.session("Run a legacy shell command.");
    let native = test.dir.path().join("legacy.jsonl");
    let log = native.with_extension("").join("local/99.log");
    fs::write(&native, "").unwrap();
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    // A text-only notice can name a real file; it still isn't artifact metadata.
    fs::write(log, "This file must not be copied.\n").unwrap();

    let preview = "legacy bash preview\n".repeat(45) + "Read local://99.log for full output\n";
    let (result, job) = {
        let session = test.app.sessions().active().unwrap();
        let writer = DomWriter::new(session.writer.as_deref().unwrap());
        let root = session.dom.root().unwrap().id;
        writer.set(root, native_attr::OMP_SESSION_FILE, native.to_str().unwrap()).unwrap();
        let turn = writer.insert(root, K::Turn, [(attr::STATUS, "done")], "").unwrap();
        let call = writer.insert(turn, K::Call, [(attr::TOOL, "bash"), (attr::STATUS, "done"), (attr::TITLE, "legacy bash")], "").unwrap();
        let result = writer.insert(call, K::Result, [(attr::IS_ERROR, false)], preview.as_str()).unwrap();
        let job = writer.insert(root, K::Job, [(attr::KIND, "shell"), (attr::STATUS, "running"), (attr::COMMAND, "legacy streamed command")], "").unwrap();
        writer.append(job, "legacy streamed excerpt\n".repeat(240)).unwrap();
        writer.close(job, "done").unwrap();
        (result, job)
    };
    let close = sessions::close(&mut test.app, &id, false);
    test.run(close);
    assert!(test.app.sessions().get(&id).is_none());
    let mut test = test.reopen();
    assert!(test.app.sessions().stored.contains_key(id.as_str()));
    test.send(Message::Shell(shell_state::Msg::OpenRecent(id.clone())));
    let session = test.app.sessions().active.clone().unwrap();
    assert_eq!(session.as_str(), id);
    let loaded = test.app.sessions().active().unwrap();
    assert!(loaded.is_local() && loaded.live_harness().is_none());
    assert_eq!(loaded.dom.get(result).unwrap().text, preview);
    for node in [result, job] {
        let node = loaded.dom.get(node).unwrap();
        assert!(node.attr(attr::TRUNCATED).is_none());
        assert!(node.attr(native_attr::OMP_OUTPUT_ARTIFACT).is_none());
    }

    assert_shell_output_preview_only(&mut test, result, job, &["Ran legacy bash"]);
}

#[test]
fn shell_output_alias_final_excerpts_cannot_be_copied_as_full_output() {
    use omgui_core::schema::native_attr;
    use omgui_harness::omp::{mapper::{Input, Mapper}, rpc::Incoming};
    use serde_json::json;

    let excerpt = "partial command output\n".repeat(239) + "Read local://9.log for full output";
    for (tool, details) in [
        ("shell", json!({"meta": {"truncation": {"artifactId": "9", "direction": "tail"}}})),
        ("exec", json!({})),
    ] {
        let mut test = workspace();
        let id = test.session("Run a shell extension command.");
        let session = test.app.sessions().get(&id).unwrap();
        let writer = session.writer.clone().unwrap();
        let w = DomWriter::new(writer.as_ref());
        let root = session.dom.root().unwrap().id;
        let native = test.dir.path().join("session.jsonl");
        let log = native.with_extension("").join("local/9.log");
        fs::write(&native, "").unwrap();
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        fs::write(log, "Unrelated native Bash output.\n").unwrap();
        w.set(root, native_attr::OMP_SESSION_FILE, native.to_str().unwrap()).unwrap();

        let mut mapper = Mapper::new(root);
        for frame in [
            json!({"type": "tool_execution_start", "toolCallId": "alias", "toolName": tool,
                "intent": "example command", "args": {"command": "example"}}),
            json!({"type": "tool_execution_update", "toolCallId": "alias", "partialResult": "streaming preview"}),
            json!({"type": "tool_execution_end", "toolCallId": "alias", "result": {
                "content": [{"type": "text", "text": excerpt}], "details": details,
            }}),
            json!({"type": "session_settled"}),
        ] {
            mapper.apply(Input::Frame(Incoming::from_json(frame)), &w).unwrap();
        }
        test.until("the alias output reaches the workspace", |app| app.sessions().get(&id).unwrap().dom.seq() == writer.seq());
        let dom = &test.app.sessions().get(&id).unwrap().dom;
        let result = dom.iter().find(|node| node.kind == K::Result && node.text == excerpt).unwrap();
        let job = dom.iter().find(|node| node.kind == K::Job && node.str_attr(attr::ID) == Some("alias")).unwrap();
        assert_eq!(job.str_attr(attr::STATUS), Some("done"), "{tool}");
        assert_eq!(job.text, excerpt, "{tool} shows the final excerpt instead of the streaming preview");
        let (result, job) = (result.id, job.id);
        assert_shell_output_preview_only(&mut test, result, job, &["Ran 1 command", "Ran example command"]);
    }
}

#[test]
fn shell_output_copies_all_lines_from_transcript_and_jobs() {
    use omgui_core::{Value, schema::native_attr};

    let capture = env::var_os("OMGUI_SHELL_OUTPUT_CAPTURE_DIR").map(PathBuf::from);
    let mut renderer = capture.as_ref().map(|_| tiny_skia());
    let click = |app: &App, target: &str| {
        let mut ui = shell_output_ui(app);
        ui.click(target).unwrap();
        ui.into_messages().collect::<Vec<_>>()
    };
    let copy = |test: &mut TestApp| {
        let messages = click(&test.app, COPY_FULL_OUTPUT);
        clipboard_write(test, messages)
    };

    for variant in [Variant::Light, Variant::Dark] {
        let tokens = builtin_tokens(variant);
        for (count, spilled) in [(20_000, false), (21_000, true)] {
            let mut test = workspace();
            test.session("Run a command with long output.");
            let session = test.app.sessions().active().unwrap();
            let writer = session.writer.clone().unwrap();
            let w = DomWriter::new(writer.as_ref());
            let root = session.dom.root().unwrap().id;
            let native = test.dir.path().join("command.jsonl");
            let log = native.with_extension("").join("local/0.log");
            let mut full = String::new();
            for n in 1..=count { writeln!(full, "{n}").unwrap(); }
            let command = format!("seq 1 {count}");
            let status = if spilled { "done" } else { "running" };
            let mut attrs = vec![(attr::KIND, Value::from("shell")), (attr::STATUS, status.into()), (attr::COMMAND, command.as_str().into())];
            let partial;
            let preview = if spilled {
                fs::write(&native, "").unwrap();
                fs::create_dir_all(log.parent().unwrap()).unwrap();
                fs::write(&log, &full).unwrap();
                w.set(root, native_attr::OMP_SESSION_FILE, native.to_str().unwrap()).unwrap();
                attrs.extend([(attr::TRUNCATED, true.into()), (native_attr::OMP_OUTPUT_ARTIFACT, "0".into())]);
                let preview = "20999\n21000\nSaved output: local://0.log\n";
                let turn = w.insert(root, K::Turn, [(attr::STATUS, "done")], "").unwrap();
                let call = w.insert(turn, K::Call, [(attr::TOOL, "bash"), (attr::STATUS, "done"), (attr::TITLE, command.as_str())], "").unwrap();
                w.insert(call, K::Result, [(attr::TRUNCATED, Value::from(true)), (native_attr::OMP_OUTPUT_ARTIFACT, "0".into())], preview).unwrap();
                preview
            } else {
                partial = "partial line\n".repeat(240);
                partial.as_str()
            };
            let job = w.insert(root, K::Job, attrs, preview).unwrap();
            let synced = |app: &App| app.sessions().active().unwrap().dom.seq() == writer.seq();
            test.until("the shell output reaches the workspace", synced);
            set_active((*tokens).clone());

            let chat_fold = format!("Ran {command}");
            let chat_fold = if spilled { chat_fold.as_str() } else { command.as_str() };
            let surfaces = [("chat", chat_fold), ("jobs", "Expand")];
            if !spilled {
                for (running, state) in [(true, "running"), (false, "closed without a final payload")] {
                    if !running {
                        w.set(job, attr::TRUNCATED, true).unwrap();
                        w.set(job, attr::STATUS, "done").unwrap();
                        test.until("the partial job closes", synced);
                    }
                    for (tab, fold) in surfaces {
                        select_shell_output_tile(&mut test, tab);
                        if running {
                            for msg in click(&test.app, fold) { test.send(msg); }
                        }
                        let mut ui = shell_output_ui(&test.app);
                        assert!(ui.find(COPY_FULL_OUTPUT).is_err(), "{tab} must not offer to copy the {state} preview");
                    }
                }
                w.set_text(job, full.as_str()).unwrap();
                w.set(job, attr::TRUNCATED, false).unwrap();
                test.until("the complete output replaces the preview", synced);
            }
            for (tab, fold) in surfaces {
                select_shell_output_tile(&mut test, tab);
                if spilled {
                    for msg in click(&test.app, fold) { test.send(msg); }
                }
                if spilled && let (Some(dir), Some(renderer)) = (&capture, &mut renderer) {
                    let theme = tokens.theme();
                    let base = theme.base();
                    let cursor = mouse::Cursor::Unavailable;
                    let mut ui = UserInterface::build(shell::view(&test.app), SHELL_OUTPUT_SIZE, Cache::new(), renderer);
                    ui.update(&[Event::Window(window::Event::RedrawRequested(Instant::now()))], cursor, renderer, &mut clipboard::Null, &mut Vec::new());
                    ui.draw(renderer, &theme, &renderer::Style { text_color: base.text_color }, cursor);
                    let physical = Size::new(SHELL_OUTPUT_SIZE.width as u32, SHELL_OUTPUT_SIZE.height as u32);
                    let rgba = renderer.screenshot(physical, 1., base.background_color);
                    let file = fs::File::create(dir.join(format!("{}-{tab}.png", variant.as_str()))).unwrap();
                    PngEncoder::new(file).write_image(&rgba, physical.width, physical.height, ExtendedColorType::Rgba8).unwrap();
                }
                assert!(copy(&mut test).as_deref() == Some(full.as_str()), "{tab} must copy every line for {command}");
            }
            if spilled {
                fs::remove_file(log).unwrap();
                test.app.shell.notice = None;
                assert!(copy(&mut test).is_none(), "a missing artifact must not copy the preview");
                assert!(test.app.shell.notice.is_some(), "explain why the saved output could not be copied");
            }
        }
    }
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
