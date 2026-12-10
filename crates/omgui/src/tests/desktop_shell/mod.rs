use crate::app::tests::TestApp;
use omgui_ui_core::app::{App, Message};
use omgui_ui_core::shell::{Msg, sidebar::SEARCH_ID, tiles::Tiles, windows::{ConfigsTab, Msg as WindowMsg, Overlay, SettingsTab}};
use omgui_ui_kit::theme::{TextRole as T, text_size as ts, tokens};
use omgui_ui_profiles::profiles::StateAccess as _;
use omgui_ui_session::sessions::{self, StateAccess as _};
use omgui_ui_shell::shell::{show_screen, sidebar, view};

mod button_bars;
mod catalog;
mod drag;
mod tiles;
mod windows;

fn shell(msg: Msg) -> Message { Message::Shell(msg) }

fn shows(app: &App, text: &str) -> bool {
    iced_test::Simulator::new(view(app)).find(text).is_ok()
}

#[test]
fn dismissing_a_notice_hides_it_and_the_next_notice_still_displays() {
    let mut test = crate::app::tests::TestApp::test("notice");
    test.app.notify("first notice");
    assert!(shows(&test.app, "first notice"));
    test.send(Message::Shell(Msg::DismissNotice));
    assert!(!shows(&test.app, "first notice"));
    test.app.notify("second notice");
    assert!(shows(&test.app, "second notice"));
}

#[test]
fn dismissed_font_notice_stays_hidden_across_identical_refreshes_and_clears_on_change() {
    use omgui_ui_profiles::screens::appearance;
    let mut test = crate::app::tests::TestApp::test("font-notice");
    let set_font = |name: &str| Message::from(appearance::Msg::Font("font.ui".into(), name.into()));
    test.send(set_font("Missing Layout Font A"));
    let first = test.app.shell.font_notice.clone().expect("missing family is reported");
    assert!(shows(&test.app, &first));

    test.send(Message::Shell(Msg::DismissFontNotice));
    test.app.shell.refresh_theme();
    assert!(!shows(&test.app, &first));

    test.send(set_font("Missing Layout Font B"));
    let second = test.app.shell.font_notice.as_deref().expect("a different missing family is reported");
    assert!(second.contains("Missing Layout Font B"));
    assert!(shows(&test.app, second));
}

#[test]
fn sidebar_new_session_label_fits_beside_its_shortcut() {
    use iced_test::selector::Candidate;

    const TITLE: &str = "New session"; // lint:allow
    let mut test = crate::app::tests::TestApp::test("omp");
    test.session("hi");
    let keymap = &test.app.shell.keymap;
    let shortcut = keymap.chord_for(&omgui_ui_core::shell::palette::CommandId::from_static("session.new")).unwrap().label(keymap.platform());
    for width in [640.0, 480.0] {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(width, 480.0), view(&test.app));
        let title = ui.find(|candidate: Candidate<'_>| match candidate {
            Candidate::Text { bounds, content, .. }
                if content == TITLE || content.strip_suffix('…').is_some_and(|prefix| !prefix.is_empty() && TITLE.starts_with(prefix)) => Some(bounds),
            _ => None,
        }).expect("the full or ellipsized sidebar title");
        assert!(title.height <= ts(T::Body) * tokens().line_height, "the sidebar label must fit on one line at {width}px: {title:?}");
        if let Ok(hint) = ui.find(shortcut.as_str()) {
            assert!(title.x + title.width <= hint.bounds().x, "the sidebar label must not overlap its shortcut at {width}px");
        }
    }
}

#[test]
fn peer_dropdown_overlays_the_sidebar_and_dismisses_without_moving_sessions() {
    use omgui_ui_core::shell::sidebar::NodeFilter;
    use omgui_settings::app::TilePresentation;
    let mut test = TestApp::test("omp");
    test.session("Review the build");
    fn render(app: &App) -> iced_test::Simulator<'_, Message> {
        iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(320., 640.), sidebar::view(app))
    }
    fn capture(ui: &mut iced_test::Simulator<'_, Message>, presentation: TilePresentation, state: &str) {
        if let Some(dir) = std::env::var_os("OMGUI_SIDEBAR_PNG") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            assert!(ui.snapshot(&tokens().theme()).unwrap().matches_image(dir.join(format!("peers-{presentation:?}-{state}.png"))).unwrap());
        }
    }
    for presentation in [TilePresentation::Detailed, TilePresentation::Compact] {
        test.app.profiles_mut().profile.sidebar_style = presentation;
        let mut ui = render(&test.app);
        capture(&mut ui, presentation, "closed");
        let projects = ui.find("Projects").unwrap().bounds();
        let input = ui.find(iced::widget::Id::new(SEARCH_ID)).unwrap().bounds();
        let trigger = ui.click("This computer").unwrap().bounds();
        for msg in ui.into_messages() { test.send(msg); }
        let mut ui = render(&test.app);
        let option = ui.find("All machines").unwrap().visible_bounds().unwrap();
        assert!(option.y >= trigger.y + trigger.height && option.y < input.y, "machine choices open directly below the selector");
        assert_eq!(ui.find("Projects").unwrap().bounds(), projects);
        capture(&mut ui, presentation, "open");
        ui.click("All machines").unwrap();
        for msg in ui.into_messages() { test.send(msg); }
        assert_eq!(test.app.shell.sidebar.filter, NodeFilter::All);
        let mut ui = render(&test.app);
        assert!(ui.find("Manage peers").is_err());
        ui.click("All machines").unwrap();
        for msg in ui.into_messages() { test.send(msg); }
        let mut ui = render(&test.app);
        ui.click("This computer").unwrap();
        for msg in ui.into_messages() { test.send(msg); }
        assert_ne!(test.app.shell.sidebar.filter, NodeFilter::All);
        let mut ui = render(&test.app);
        ui.click("This computer").unwrap();
        for msg in ui.into_messages() { test.send(msg); }
        let mut ui = render(&test.app);
        ui.point_at(iced::Point::new(1., 1.));
        ui.simulate(iced_test::simulator::click());
        for msg in ui.into_messages() { test.send(msg); }
        assert!(render(&test.app).find("Manage peers").is_err(), "an outside click dismisses the list");
    }
}

#[test]
fn help_routes_from_the_machine_menu_and_palette() {
    use omgui_ui_core::shell::palette::Message as Palette;
    use omgui_settings::models::login::UrlOpener;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Browser(Mutex<Vec<String>>);
    impl UrlOpener for Browser {
        fn open_url(&self, url: &str) -> omgui_util::error::Result<()> {
            self.0.lock().unwrap().push(url.to_owned());
            Ok(())
        }
    }
    let browser = Arc::new(Browser::default());
    let mut test = TestApp::test_with_opener("omp", browser.clone());
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(320., 640.), sidebar::view(&test.app));
    ui.click("This computer").unwrap();
    for msg in ui.into_messages() { test.send(msg); }
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(320., 640.), sidebar::view(&test.app));
    ui.click("Getting started").unwrap();
    for msg in ui.into_messages() { test.send(msg); }
    assert!(!test.app.shell.sidebar.machines_open);

    test.send(shell(Msg::Palette(Palette::Open)));
    test.send(shell(Msg::Palette(Palette::QueryChanged("documentation".into()))));
    test.send(shell(Msg::Palette(Palette::Submit)));
    assert_eq!(*browser.0.lock().unwrap(), [
        "https://github.com/MrGreenGaming14/omp-gui/blob/main/docs/first-run.md",
        "https://github.com/MrGreenGaming14/omp-gui/blob/main/docs/README.md",
    ]);
    test.send(shell(Msg::Palette(Palette::Open)));
    test.send(shell(Msg::Palette(Palette::QueryChanged("help keyboard".into()))));
    test.send(shell(Msg::Palette(Palette::Submit)));
    assert!(test.app.shell.palette.shortcuts_only());
}

#[test]
fn escape_from_peer_choices_keeps_the_narrow_session_picker_open() {
    let mut test = TestApp::test("omp");
    test.app.profiles_mut().profile.chat_first = true;
    test.app.shell.tiles = Tiles::from_layout(&omgui_settings::app::Layout::chat_first());
    fn render(app: &App) -> iced_test::Simulator<'_, Message> {
        iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(620., 740.), view(app))
    }
    for target in ["Sessions", "This computer"] {
        let mut ui = render(&test.app);
        ui.click(target).unwrap();
        for msg in ui.into_messages() { test.send(msg); }
    }
    assert!(render(&test.app).find("Manage peers").unwrap().visible_bounds().is_some());
    test.key(iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape), iced::keyboard::Modifiers::empty());
    let mut ui = render(&test.app);
    assert!(ui.find("Manage peers").is_err());
    assert!(ui.find("This computer").unwrap().visible_bounds().is_some());
}

#[test]
fn sidebar_rail_reserves_space_only_in_the_list_viewport() {
    use iced::{Settings, Size};
    use iced_test::Simulator;

    let mut test = crate::app::tests::TestApp::test("omp");
    test.session("Review the build");
    let original = tokens();
    let mut framed = (*original).clone();
    let overrides = toml::from_str("[style.sidebar.list.base]\nrail.color = 'accent'\nrail.width = 2\nrail.gap = 8\n[style.button.new_session.base]\nbg = 'accent'\nfg = 'on.accent'\ncut.bottom_right = 12").unwrap();
    assert!(framed.apply_table(&overrides).is_empty());
    for size in [Size::new(320.0, 640.0), Size::new(210.0, 480.0)] {
        let layout = |set: &omgui_ui_kit::theme::TokenSet| {
            omgui_ui_kit::theme::set_active(set.clone());
            let mut ui = Simulator::with_size(Settings::default(), size, sidebar::view(&test.app));
            ["Projects", "Recents", "Settings"].map(|s| ui.find(s).unwrap().bounds())
        };
        let [projects, recents, footer] = layout(&original);
        let [framed_projects, framed_recents, framed_footer] = layout(&framed);
        assert!(framed_projects.x >= projects.x + 8.0 && framed_recents.x >= recents.x + 8.0);
        assert_eq!((framed_footer.x, framed_footer.size()), (footer.x, footer.size()));
        assert!((framed_footer.y - footer.y).abs() < 0.01, "the rail must not move the footer");
        if let Some(dir) = std::env::var_os("OMGUI_SIDEBAR_PNG") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            let mut ui = Simulator::with_size(Settings::default(), size, sidebar::view(&test.app));
            assert!(ui.snapshot(&framed.theme()).unwrap().matches_image(dir.join(format!("rail-{}.png", size.width))).unwrap());
        }
    }
    omgui_ui_kit::theme::set_active((*original).clone());
}

#[test]
fn a_session_that_finishes_in_the_background_is_marked_done_until_opened() {
    use omgui_core::{DomWriter, ElementKind, TurnStatus, attr};
    use omgui_ui_session::sessions::Session;

    let open = |id: &str| Message::Shell(Msg::Sidebar(omgui_ui_core::shell::sidebar::Msg::OpenSession(id.to_owned())));
    let mut test = crate::app::tests::TestApp::test("omp");
    let first = test.session("first");
    let second = test.session("second");
    assert!(test.app.shell.sidebar.done.is_empty(), "a turn that ends in view leaves no mark");

    test.send(open(&first));
    test.until("first is active", |app| app.sessions().is_active(&first));
    test.prompt("again");
    test.send(open(&second));
    test.until("first finishes in the background", |app| app.sessions().get(&first).is_some_and(|s| !s.busy()));
    assert!(test.app.shell.sidebar.done.contains(&first), "the finished background session is marked");
    assert!(!test.app.shell.sidebar.done.contains(&second));

    let third = test.session("third");
    let session = test.app.sessions().get(&third).unwrap();
    let root = session.dom.root().unwrap().id;
    DomWriter::new(session.writer.clone().unwrap().as_ref()).insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running.as_str())], "").unwrap();
    test.until("third runs", |app| app.sessions().get(&third).is_some_and(Session::running));
    test.send(open(&second));
    if let Some(dir) = std::env::var_os("OMGUI_SIDEBAR_PNG") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(300.0, 480.0), sidebar::view(&test.app));
        for frame in 0..12 {
            assert!(ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(dir.join(format!("sidebar-{frame:02}.png"))).unwrap());
            std::thread::sleep(std::time::Duration::from_millis(75));
        }
        let mut themed = (*tokens()).clone();
        assert!(themed.apply_table(&toml::from_str("[color]\nloader = \"#ff7bb0\"\ndone = \"#79c0ff\"").unwrap()).is_empty());
        let theme = themed.theme();
        omgui_ui_kit::theme::set_active(themed);
        assert!(ui.snapshot(&theme).unwrap().matches_image(dir.join("sidebar-themed.png")).unwrap());
    }

    test.send(open(&first));
    test.until("first is active again", |app| app.sessions().is_active(&first));
    assert!(!test.app.shell.sidebar.done.contains(&first), "opening the session clears its mark");
}

#[test]
fn workspace_controls_survive_removing_chat_and_never_resurrect_it_to_show_settings() {
    use omgui_settings::app::Layout;
    let mut test = TestApp::test("omp");
    test.app.profiles_mut().profile.chat_first = true;
    test.app.shell.tiles = Tiles::from_layout(&Layout::chat_first());
    let (pane, index) = test.app.shell.tiles.find("chat").unwrap();
    test.app.shell.tiles.close(pane, index).unwrap();
    let mut ui = iced_test::Simulator::new(view(&test.app));
    ui.click("Settings").unwrap();
    for m in ui.into_messages().collect::<Vec<_>>() { test.send(m); }
    assert!(matches!(test.app.shell.windows.overlay, Some(Overlay::Settings(SettingsTab::General))));
    assert!(!test.app.shell.tiles.contains("chat"));
    test.send(shell(Msg::Window(WindowMsg::OpenSettings(SettingsTab::Updates))));
    assert!(matches!(test.app.shell.windows.overlay, Some(Overlay::Settings(SettingsTab::Updates))));
    assert!(!test.app.shell.tiles.contains("screen.updates"));
    test.send(shell(Msg::Window(WindowMsg::CloseOverlay)));
    let task = show_screen(&mut test.app, "projects");
    test.run(task);
    assert!(test.app.shell.tiles.rendered("screen.projects"));
    assert!(shows(&test.app, "New project"));
    assert!(!test.app.shell.tiles.contains("chat"));
    test.command("panel.reveal.chat");
    assert!(test.app.shell.tiles.rendered("chat"));
}

#[test]
fn workbench_edges_and_icon_only_mode_move_controls_not_tiles() {
    use omgui_settings::app::ActivityBarPlacement::*;
    let mut test = TestApp::test("omp");
    test.app.profiles_mut().profile.activity_pins = vec!["action.configs".into(), "action.settings".into()];
    test.app.profiles_mut().profile.activity_labels = false;
    let size = iced::Size::new(1080., 740.);
    for placement in [Left, Right, Top, Bottom, Hidden] {
        test.app.profiles_mut().profile.activity_bar = placement;
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, view(&test.app));
        let marker = ui.find(iced::widget::Id::new("activity:action.settings"));
        if placement == Hidden { assert!(marker.is_err()); continue; }
        let center = marker.unwrap().bounds().center();
        match placement {
            Left => assert!(center.x < size.width * 0.15),
            Right => assert!(center.x > size.width * 0.85),
            Top => assert!(center.y < size.height * 0.15),
            Bottom => assert!(center.y > size.height * 0.85),
            _ => unreachable!(),
        }
        ui.click(iced::widget::Id::new("activity:action.configs")).unwrap();
        for m in ui.into_messages().collect::<Vec<_>>() { test.send(m); }
        assert!(matches!(test.app.shell.windows.overlay, Some(Overlay::Configs(ConfigsTab::Models))));
        test.send(shell(Msg::Window(WindowMsg::CloseOverlay)));
    }
    test.command("activity.pins.open");
    assert!(matches!(test.app.shell.windows.overlay, Some(Overlay::Settings(SettingsTab::Workspace))));
}

#[test]
fn sidebar_utilities_replace_the_stock_rail_and_open_the_same_commands_when_collapsed() {
    use omgui_settings::app::{ActivityBarPlacement, Layout, TilePresentation};
    use omgui_ui_usage::usage;

    let mut test = TestApp::test("omp");
    let profile = &mut test.app.profiles_mut().profile;
    profile.chat_first = true;
    profile.sidebar_style = TilePresentation::Compact;
    profile.activity_bar = ActivityBarPlacement::Hidden;
    test.app.shell.tiles = Tiles::from_layout(&Layout::chat_first());
    let data = usage::parse(r#"{"reports":[{"provider":"openai-codex","limits":[{"window":{"id":"5h"},"amount":{"usedFraction":1}}]}]}"#).unwrap();
    test.send(Message::from(usage::Msg::Loaded(Ok(data))));
    fn render(app: &App, width: f32) -> iced_test::Simulator<'_, Message> {
        iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(width, 800.), view(app))
    }
    for w in [1280., 360.] {
        macro_rules! click { ($target:expr) => {{
            let mut ui = render(&test.app, w);
            ui.click($target).unwrap();
            for m in ui.into_messages().collect::<Vec<_>>() { test.send(m); }
        }}; }
        if w < 400. { click!("Sessions"); }
        {
            let mut ui = render(&test.app, w);
            for label in ["Commands", "Updates", "Configs", "Settings", "Usage", "5h 100%", "7d —"] {
                assert!(ui.find(label).is_ok(), "missing {label} at {w}");
            }
            assert!(ui.find("OpenAI Codex").is_err(), "Usage should start collapsed at {w}");
            assert!(ui.find(iced::widget::Id::new("activity:action.panels")).is_err());
        }
        click!("Commands");
        assert!(test.app.shell.palette.is_open());
        assert!(test.app.shell.picker.is_none());
        test.command("palette.toggle");
    }
}

#[test]
fn projects_show_their_sessions_inline_without_removing_them_from_sessions() {
    use omgui_projects::model::ProjectSettings;
    use omgui_ui_settings::settings::projects::{self, Msg as Project};
    use omgui_settings::app::{Layout, TilePresentation};

    let mut test = TestApp::test("omp");
    test.app.profiles_mut().profile.chat_first = true;
    test.app.profiles_mut().profile.sidebar_style = TilePresentation::Compact;
    test.app.shell.tiles = Tiles::from_layout(&Layout::chat_first());
    for project in ["Design Studio", "Terminal Tools"] {
        let path = test.app.services.dirs.data.join("projects").join(format!("{}.json", project.replace(' ', "%20")));
        omgui_util::fs::write_json_atomic(&path, &ProjectSettings::default()).unwrap();
    }
    test.send(Message::from(Project::RefreshCatalogue));
    test.send(Message::from(Project::Activate("Design Studio".into())));
    let node = test.app.services.node.key.clone();
    let rows = [("design-review", "Journal review", Some("Design Studio")), ("standalone", "Release notes", None)].map(|(id, title, project)| {
        let summary = omgui_contracts_base::session::SessionSummary {
            id: id.into(), title: title.into(), project: project.map(str::to_owned), node: node.clone(), waiting: false, updated: 0,
        };
        (omgui_bus::SessionId::from(id), sessions::Stored {
            summary, parent: None, forked_at: None, harness: None, model: None,
            delegated: false, attached_delegation: false, turns: None,
        })
    });
    test.send(Message::from(sessions::Msg::Stored { rows: rows.into(), problems: Vec::new(), empty: Vec::new() }));

    fn render(app: &App, width: f32) -> iced_test::Simulator<'_, Message> {
        iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(width, 800.), view(app))
    }
    for (width, narrow) in [(1280., false), (620., true)] {
        if narrow {
            let mut ui = render(&test.app, width);
            assert!(ui.find("Projects").is_err(), "the narrow header hasn't opened its picker");
            ui.click("Sessions").unwrap();
            for msg in ui.into_messages() { test.send(msg); }
        }
        let mut ui = render(&test.app, width);
        let projects = ui.find("Projects").unwrap().bounds();
        let selected = ui.find("Design Studio").unwrap().bounds();
        let other = ui.find("Terminal Tools").unwrap().bounds();
        let find_review = |after: f32| move |candidate: iced_test::selector::Candidate<'_>| match candidate {
            iced_test::selector::Candidate::Text { bounds, content, .. }
                if content == "Journal review" && bounds.y > after => Some(bounds),
            _ => None,
        };
        let nested = ui.find(find_review(selected.y)).unwrap();
        let general = ui.find("Release notes").unwrap().bounds();
        assert!(projects.y < selected.y && nested.y < other.y && other.y < general.y, "only the selected project's sessions belong under its project at {width}px");
        assert!(ui.find(find_review(other.y)).is_ok(), "the same session remains in the general list");
    }

    let mut ui = render(&test.app, 620.);
    ui.click(iced::widget::Id::new(SEARCH_ID)).unwrap();
    ui.typewrite("studio");
    for msg in ui.into_messages() { test.send(msg); }
    let mut ui = render(&test.app, 620.);
    assert!(ui.find("Terminal Tools").is_err() && ui.find("Release notes").is_err());
    assert!(ui.find("Journal review").is_ok(), "the project name also matches its sessions");
    ui.click("Design Studio").unwrap();
    let messages: Vec<_> = ui.into_messages().collect();
    assert!(messages.iter().any(|message| matches!(message, Message::Shell(Msg::Sidebar(omgui_ui_core::shell::sidebar::Msg::OpenProject(project))) if project == "Design Studio")));
    for msg in messages { test.send(msg); }
    assert_eq!(projects::shown(&test.app), Some("Design Studio"));
    assert!(test.app.shell.picker.is_none(), "selecting a project dismisses the picker");
}
