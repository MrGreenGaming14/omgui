use crate::app::Message;

use super::*;

fn shows(app: &App, text: &str) -> bool {
    iced_test::Simulator::new(view(app)).find(text).is_ok()
}

#[test]
fn dismissing_a_notice_hides_it_and_the_next_notice_still_displays() {
    let mut test = App::test("notice");
    test.app.notify("first notice");
    assert!(shows(&test.app, "first notice"));
    test.send(Message::Shell(Msg::DismissNotice));
    assert!(!shows(&test.app, "first notice"));
    test.app.notify("second notice");
    assert!(shows(&test.app, "second notice"));
}

#[test]
fn dismissed_font_notice_stays_hidden_across_identical_refreshes_and_clears_on_change() {
    use crate::settings::appearance;
    let mut test = App::test("font-notice");
    let set_font = |name: &str| Message::Appearance(appearance::Msg::Font("font.ui".into(), name.into()));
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
fn workspace_controls_survive_removing_chat_and_never_resurrect_it_to_show_settings() {
    use omgui_settings::app::Layout;
    let mut test = App::test("omp");
    test.app.profiles.profile.chat_first = true;
    test.app.shell.tiles = tiles::Tiles::from_layout(&Layout::chat_first());
    let (pane, index) = test.app.shell.tiles.find("chat").unwrap();
    test.app.shell.tiles.close(pane, index).unwrap();
    let mut ui = iced_test::Simulator::new(view(&test.app));
    ui.click("Settings").unwrap();
    for m in ui.into_messages().collect::<Vec<_>>() { test.send(m); }
    assert!(matches!(test.app.shell.windows.overlay, Some(Overlay::Settings(windows::SettingsTab::General))));
    assert!(!test.app.shell.tiles.contains("chat"));
    test.send(shell(Msg::Window(windows::Msg::CloseOverlay)));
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
    let mut test = App::test("omp");
    test.app.profiles.profile.activity_pins = vec!["action.configs".into(), "action.settings".into()];
    test.app.profiles.profile.activity_labels = false;
    let size = iced::Size::new(1080., 740.);
    for placement in [Left, Right, Top, Bottom, Hidden] {
        test.app.profiles.profile.activity_bar = placement;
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
        assert!(matches!(test.app.shell.windows.overlay, Some(Overlay::Configs(windows::ConfigsTab::Models))));
        test.send(shell(Msg::Window(windows::Msg::CloseOverlay)));
    }
    test.command("activity.pins.open");
    assert!(matches!(test.app.shell.windows.overlay, Some(Overlay::Settings(windows::SettingsTab::Workspace))));
}

#[test]
fn sidebar_utilities_replace_the_stock_rail_and_open_the_same_commands_when_collapsed() {
    use omgui_settings::app::Layout;
    let mut test = App::test("omp");
    test.app.profiles.profile.chat_first = true;
    test.app.shell.tiles = tiles::Tiles::from_layout(&Layout::chat_first());
    let data = crate::usage::parse(r#"{"reports":[{"provider":"openai-codex","limits":[{"window":{"id":"5h"},"amount":{"usedFraction":1}}]}]}"#).unwrap();
    test.send(Message::Usage(crate::usage::Msg::Loaded(Ok(data))));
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
fn projects_and_sessions_share_search_and_navigation_without_duplicate_session_rows() {
    use crate::settings::projects::{self, Msg as Project};
    use omgui_projects::ProjectSummary;
    use omgui_settings::app::{Layout, TilePresentation};

    let mut test = App::test("omp");
    test.app.profiles.profile.chat_first = true;
    test.app.profiles.profile.sidebar_style = TilePresentation::Compact;
    test.app.shell.tiles = tiles::Tiles::from_layout(&Layout::chat_first());
    let projects = [("Design Studio", 1), ("Terminal Tools", 0)].map(|(name, sessions)| ProjectSummary {
        name: name.into(), cwd: None, sessions, last_active: 0,
    });
    test.send(Message::Projects(Project::Listed(Ok(projects.into()))));
    test.send(Message::Projects(Project::Activate("Design Studio".into())));
    let node = test.app.services.node.key.clone();
    let rows = [("design-review", "Journal review", Some("Design Studio")), ("standalone", "Release notes", None)].map(|(id, title, project)| {
        let summary = omgui_contracts::session::SessionSummary {
            id: id.into(), title: title.into(), project: project.map(str::to_owned), node: node.clone(), waiting: false, updated: 0,
        };
        (omgui_bus::SessionId::from(id), crate::sessions::Stored { summary, parent: None, forked_at: None, turns: None })
    });
    test.send(Message::Sessions(crate::sessions::Msg::Stored { rows: rows.into(), problems: Vec::new(), empty: Vec::new() }));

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
        let session = ui.find("Journal review").unwrap().bounds();
        assert!(projects.y < selected.y && selected.y < other.y && other.y < session.y, "the first session row must not be nested under the selected project at {width}px");
        if !narrow {
            let sessions = ui.find("Sessions").unwrap().bounds();
            assert!(other.y < sessions.y && sessions.y < session.y);
        }
    }

    let mut ui = render(&test.app, 620.);
    ui.click(iced::widget::Id::new(sidebar::SEARCH_ID)).unwrap();
    ui.typewrite("studio");
    for msg in ui.into_messages() { test.send(msg); }
    let mut ui = render(&test.app, 620.);
    assert!(ui.find("Terminal Tools").is_err() && ui.find("Release notes").is_err());
    assert!(ui.find("Journal review").is_ok(), "the project name also matches its sessions");
    ui.click("Design Studio").unwrap();
    for msg in ui.into_messages() { test.send(msg); }
    assert_eq!(projects::shown(&test.app), Some("Design Studio"));
    assert!(test.app.shell.picker.is_none(), "selecting a project dismisses the picker");
}
