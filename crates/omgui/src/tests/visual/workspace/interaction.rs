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
type WorkspaceUi<'a> = UserInterface<'a, Message, iced::Theme, Renderer>;

fn frame(
    test: &mut TestApp, renderer: &mut Renderer, cache: Cache, events: &[Event],
) -> (Cache, Option<Id>, Vec<iced::event::Status>) {
    frame_at(test, renderer, cache, events, mouse::Cursor::Unavailable, false, focused_id)
}

fn focused_id(ui: &mut WorkspaceUi<'_>, renderer: &mut Renderer) -> Option<Id> {
    use iced::advanced::widget::{Operation as _, operation::Outcome};
    let mut focused = operation::focusable::find_focused();
    ui.operate(renderer, &mut operation::black_box(&mut focused));
    if let Outcome::Some(id) = focused.finish() { Some(id) } else { None }
}

fn frame_at<T>(
    test: &mut TestApp,
    renderer: &mut Renderer,
    cache: Cache,
    events: &[Event],
    cursor: mouse::Cursor,
    settle: bool,
    inspect: impl FnOnce(&mut WorkspaceUi<'_>, &mut Renderer) -> T,
) -> (Cache, T, Vec<iced::event::Status>) {
    use iced::event::Status;
    use iced_runtime::Action;
    let main = test.app.shell.windows.main.unwrap();
    let mut ui = UserInterface::build(test.app.view_window(main), WORKSPACE_SIZE, cache, renderer);
    let mut messages = Vec::new();
    let (state, statuses) = ui.update(events, cursor, renderer, &mut clipboard::Null, &mut messages);
    // Match the desktop subscriptions for window events, modifiers, and ignored key presses.
    messages.extend(events.iter().zip(&statuses).filter_map(|(event, status)| match (event, status) {
        (Event::Keyboard(event @ iced::keyboard::Event::KeyPressed { .. }), Status::Ignored) => Some(Message::Key(event.clone())),
        (Event::Keyboard(iced::keyboard::Event::ModifiersChanged(modifiers)), _) => Some(Message::Shell(shell_state::Msg::Modifiers(*modifiers))),
        (Event::Window(event @ (window::Event::Focused | window::Event::Resized(_))), _) => Some(Message::Window(main, event.clone())),
        _ => None,
    }));
    let mut stale = matches!(state, iced_runtime::user_interface::State::Outdated);
    let mut redraws = 0;
    loop {
        if !stale && messages.is_empty() {
            if !settle { break; }
            // Scroll callbacks and newly virtualized row measurements arrive on redraw.
            assert!(redraws < 16, "the workspace did not settle after redraws");
            redraws += 1;
            let redraw = Event::Window(window::Event::RedrawRequested(Instant::now()));
            let (state, _) = ui.update(&[redraw], cursor, renderer, &mut clipboard::Null, &mut messages);
            stale = matches!(state, iced_runtime::user_interface::State::Outdated);
            if !stale && messages.is_empty() { break; }
        }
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
    let output = inspect(&mut ui, renderer);
    (ui.into_cache(), output, statuses)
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

const EARLIEST_HISTORY: &str = "Earliest history entry";
const LATEST_HISTORY: &str = "Latest history entry";

#[derive(Debug)]
struct TranscriptView {
    bounds: iced::Rectangle,
    offset: f32,
    end: f32,
    focused: Option<Id>,
    earliest: Option<bool>,
    latest: bool,
    jump: bool,
}

impl TranscriptView {
    fn read(ui: &mut WorkspaceUi<'_>, renderer: &mut Renderer) -> Self {
        fn select<T: Clone + Send>(
            ui: &mut WorkspaceUi<'_>,
            renderer: &Renderer,
            selector: impl iced_test::Selector<Output = T> + Send,
        ) -> Option<T> {
            use iced::advanced::widget::{Operation as _, operation::Outcome};
            let mut find = selector.find();
            ui.operate(renderer, &mut operation::black_box(&mut find));
            if let Outcome::Some(target) = find.finish() { target } else { None }
        }

        // This fixture has one scrollable several screenfuls tall. Find it by
        // geometry, not by Chat's private widget ID or saved scroll state.
        let (bounds, content, offset) = select(ui, renderer, |candidate: Candidate<'_>| match candidate {
            Candidate::Scrollable { bounds, content_bounds, translation, .. }
                if content_bounds.height > bounds.height * 3.0 => Some((bounds, content_bounds.height, translation.y)),
            _ => None,
        }).expect("the long transcript has a scrollable viewport");
        let earliest = select(ui, renderer, EARLIEST_HISTORY).map(|text| text.visible_bounds().is_some());
        let latest = select(ui, renderer, LATEST_HISTORY).is_some_and(|text| text.visible_bounds().is_some());
        let jump = select(ui, renderer, "Jump to latest ↓").is_some();
        Self { bounds, offset, end: content - bounds.height, focused: focused_id(ui, renderer), earliest, latest, jump }
    }

    fn assert_top(&self, via: &str) {
        assert!(self.offset.abs() < 1.0 && self.earliest == Some(true) && !self.latest && self.jump,
            "{via} should reveal earlier history at the top: {self:?}");
    }

    fn assert_end(&self, via: &str) {
        assert!((self.offset - self.end).abs() < 1.0 && self.earliest.is_none() && self.latest && !self.jump,
            "{via} should show the latest history and follow: {self:?}");
    }
}

struct TranscriptReplay {
    cache: Cache,
    renderer: Renderer,
}

impl TranscriptReplay {
    fn frame(&mut self, test: &mut TestApp, events: &[Event], cursor: mouse::Cursor) -> (TranscriptView, Vec<iced::event::Status>) {
        let (cache, view, statuses) = frame_at(
            test, &mut self.renderer, std::mem::take(&mut self.cache), events, cursor, true, TranscriptView::read,
        );
        self.cache = cache;
        (view, statuses)
    }

    fn key(&mut self, test: &mut TestApp, key: Named, modifiers: iced::keyboard::Modifiers) -> (TranscriptView, iced::event::Status) {
        let Message::Key(pressed) = shortcut(iced::keyboard::Key::Named(key), modifiers) else { unreachable!() };
        let (view, statuses) = self.frame(test, &[
            Event::Keyboard(iced::keyboard::Event::ModifiersChanged(modifiers)),
            Event::Keyboard(pressed),
            iced_test::simulator::release_key(key),
            Event::Keyboard(iced::keyboard::Event::ModifiersChanged(iced::keyboard::Modifiers::empty())),
        ], mouse::Cursor::Unavailable);
        (view, statuses[1])
    }

    fn capture(&mut self, test: &TestApp, dir: Option<&Path>, variant: Variant, stage: &str) {
        let Some(dir) = dir else { return; };
        let theme = test.app.theme();
        let base = theme.base();
        let mut ui = UserInterface::build(
            test.app.view_window(test.app.shell.windows.main.unwrap()), WORKSPACE_SIZE,
            std::mem::take(&mut self.cache), &mut self.renderer,
        );
        ui.draw(&mut self.renderer, &theme, &renderer::Style { text_color: base.text_color }, mouse::Cursor::Unavailable);
        self.cache = ui.into_cache();
        let physical = Size::new(WORKSPACE_SIZE.width as u32, WORKSPACE_SIZE.height as u32);
        let rgba = self.renderer.screenshot(physical, 1., base.background_color);
        let file = fs::File::create(dir.join(format!("{}-{stage}.png", variant.as_str()))).unwrap();
        PngEncoder::new(file).write_image(&rgba, physical.width, physical.height, ExtendedColorType::Rgba8).unwrap();
    }
}

#[test]
fn transcript_keyboard_scroll_reaches_virtualized_history() {
    use iced::event::Status;
    use iced::keyboard::Modifiers;
    use iced_test::simulator::typewrite;

    let capture = env::var_os("OMGUI_TRANSCRIPT_KEYBOARD_CAPTURE_DIR").map(PathBuf::from);
    if let Some(dir) = &capture { fs::create_dir_all(dir).unwrap(); }
    for variant in [Variant::Light, Variant::Dark] {
        let mut test = workspace();
        let id = test.session("Review the work log.");
        let session = test.app.sessions().get(&id).unwrap();
        let root = session.dom.root().unwrap().id;
        let turn = sessions::turns(&session.dom).last().unwrap().id;
        let sink = session.writer.clone().unwrap();
        let rows = std::iter::once(EARLIEST_HISTORY.to_owned())
            .chain((1..192).map(|n| format!("History entry {n}")))
            .chain(std::iter::once(LATEST_HISTORY.to_owned()));
        sink.commit_batch_if_revision(sink.seq(), rows.map(|text| Draft::insert(turn, K::Message, [(attr::ROLE, "system")], text))).unwrap();
        test.until("the history reaches the rendered session", |app| app.sessions().get(&id).unwrap().dom.seq() == sink.seq());
        let session = omgui_bus::SessionId::from(id);
        let tokens = builtin_tokens(variant);
        set_active((*tokens).clone());
        test.app.shell.theme = tokens.theme();
        test.app.shell.windows.main = Some(window::Id::unique());
        let mut replay = TranscriptReplay { cache: Cache::new(), renderer: tiny_skia() };
        let away = mouse::Cursor::Unavailable;
        let none = Modifiers::empty();
        let initial = replay.frame(&mut test, &[
            Event::Window(window::Event::Focused), Event::Window(window::Event::Resized(WORKSPACE_SIZE)),
        ], away).0;
        initial.assert_end("opening the conversation");

        let primary = test.app.shell.keymap.platform().primary();
        replay.frame(&mut test, &chord("l", primary), away);
        let typed = typewrite("draft").collect::<Vec<_>>();
        let composer = replay.frame(&mut test, &typed, away).0.focused.expect("the composer has focus");
        assert_eq!(chat::draft_text(&test.app, Some(&session)), "draft");
        replay.key(&mut test, Named::PageUp, none).0.assert_end("Page Up while editing");

        // The right-hand side of the transcript contains no links, controls,
        // or message text at this height. Click there to leave the composer.
        let blank = iced::Point::new(initial.bounds.x + initial.bounds.width * 0.9, initial.bounds.center_y());
        let cursor = mouse::Cursor::Available(blank);
        let clicked = replay.frame(&mut test, &[
            Event::Mouse(mouse::Event::CursorMoved { position: blank }),
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
        ], cursor).0;
        let viewport = clicked.focused.expect("clicking a blank part of the transcript gives it focus");
        assert_ne!(viewport, composer);
        let typed = typewrite("leak").collect::<Vec<_>>();
        replay.frame(&mut test, &typed, away);
        assert_eq!(chat::draft_text(&test.app, Some(&session)), "draft", "typing in the viewport must not edit the composer");

        let reverse = replay.key(&mut test, Named::Tab, Modifiers::SHIFT).0;
        assert_ne!(reverse.focused.as_ref(), Some(&viewport), "Shift+Tab must leave the viewport");
        replay.key(&mut test, Named::PageUp, none).0.assert_end("Page Up after leaving the transcript");
        let tab = replay.key(&mut test, Named::Tab, none).0;
        assert_eq!(tab.focused.as_ref(), Some(&viewport), "Tab must return to the viewport");
        replay.capture(&test, capture.as_deref(), variant, "01-latest");

        let up = replay.key(&mut test, Named::ArrowUp, none).0;
        assert!(up.offset < tab.offset && tab.offset - up.offset < up.bounds.height / 2.0, "Up scrolls by a small step: {up:?}");
        let down = replay.key(&mut test, Named::ArrowDown, none).0;
        assert!(down.offset > up.offset, "Down scrolls toward the latest messages: {down:?}");
        let page_up = replay.key(&mut test, Named::PageUp, none).0;
        assert!(down.offset - page_up.offset > page_up.bounds.height / 2.0 && page_up.offset > 0.0,
            "Page Up scrolls a substantial part of a page without jumping to the top: {page_up:?}");
        replay.capture(&test, capture.as_deref(), variant, "02-page-up");

        // Modified page keys belong to the workspace shortcut subscription.
        for key in [Named::PageUp, Named::PageDown] {
            let (view, status) = replay.key(&mut test, key, primary);
            assert_eq!(status, Status::Ignored, "the transcript must not consume the workspace {key:?} shortcut");
            assert_eq!(view.offset, page_up.offset);
        }

        replay.key(&mut test, Named::Home, none).0.assert_top("Home");
        replay.key(&mut test, Named::ArrowUp, none).0.assert_top("Up at the top boundary");
        replay.capture(&test, capture.as_deref(), variant, "03-home");
        let page_down = replay.key(&mut test, Named::PageDown, none).0;
        assert!(page_down.offset > page_down.bounds.height / 2.0 && page_down.offset < page_down.end
            && page_down.earliest != Some(true), "Page Down moves the first entry out of the viewport: {page_down:?}");
        replay.key(&mut test, Named::End, none).0.assert_end("End");
        replay.key(&mut test, Named::Home, Modifiers::CTRL).0.assert_top("Ctrl+Home");
        replay.key(&mut test, Named::End, Modifiers::CTRL).0.assert_end("Ctrl+End");

        let writer = DomWriter::new(sink.as_ref());
        let live_turn = writer.insert(root, K::Turn, [(attr::STATUS, "running")], "").unwrap();
        let live = writer.insert(live_turn, K::Message, [(attr::ROLE, "assistant"), (attr::STATUS, "streaming")], "Checking the work log.").unwrap();
        test.until("the live reply appears", |app| app.sessions().active().unwrap().dom.seq() == sink.seq());
        let live_start = replay.frame(&mut test, &[], away).0;
        live_start.assert_end("a new reply after returning to the end");
        writer.append(live, "\n\nThe check passed. This reply is still in view.").unwrap();
        test.until("the live reply grows", |app| app.sessions().active().unwrap().dom.seq() == sink.seq());
        let live_end = replay.frame(&mut test, &[], away).0;
        live_end.assert_end("a streamed chunk after returning to the end");
        assert!(live_end.offset > live_start.offset, "the viewport follows the growing reply");
        replay.capture(&test, capture.as_deref(), variant, "04-live-end");

        let wheel = |y| Event::Mouse(mouse::Event::WheelScrolled { delta: mouse::ScrollDelta::Pixels { x: 0.0, y } });
        replay.frame(&mut test, &[wheel(100_000.0)], cursor).0.assert_top("wheel up");
        replay.frame(&mut test, &[wheel(-100_000.0)], cursor).0.assert_end("wheel down");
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
