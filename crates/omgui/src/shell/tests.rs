use omgui_ui_core::app::Message;

use super::*;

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
    use omgui_ui_session::sessions::{Session, StateAccess as _};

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
