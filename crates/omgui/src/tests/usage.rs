use omgui_settings::app::TilePresentation;
use omgui_ui_core::app::{App, Message};
use omgui_ui_core::shell::windows::Overlay;
use omgui_ui_profiles::profiles::StateAccess as _;
use omgui_ui_usage::usage::{self, Msg};

use crate::app::tests::TestApp;

#[test]
fn full_usage_shows_accounts_and_windows_before_expanding_anything() {
    let mut test = TestApp::test("omp");
    let data = usage::parse(r#"{"reports":[
        {"provider":"anthropic","metadata":{"email":"alice@example.org","credentialId":"private-credential"},"resetCredits":{"availableCount":1,"redeemableCount":1},
         "limits":[{"label":"Five hours","window":{"id":"5h"},"amount":{"usedFraction":0}},{"label":"Seven days","window":{"id":"7d"},"amount":{"usedFraction":0.41}}]},
        {"provider":"anthropic","metadata":{"orgName":"Shared"},"limits":[{"label":"Daily quota","window":{"id":"1d","resetsAt":1}}]},
        {"provider":"openai-codex","metadata":{"accountId":"private-account-id"}}
    ], "accountsWithoutUsage":[{"provider":"openai-codex","credentialId":"private-unreported-credential"}]}"#).unwrap();
    test.send(Message::from(Msg::Loaded(Ok(data))));
    let mut ui = iced_test::Simulator::new(usage::view(&test.app));
    for text in ["Anthropic · 2 accounts", "a•••@e•••.org", "Shared", "Use a reset", "Five hours", "0% used", "Seven days", "41% used", "Daily quota", "Not reported", "Resets in 0m", "OpenAI Codex · 2 accounts", "Email unavailable", "Quota not reported"] {
        assert!(ui.find(text).is_ok(), "missing {text}");
    }
    for text in ["alice@example.org", "private-credential", "private-account-id", "private-unreported-credential"] {
        assert!(ui.find(text).is_err(), "the page exposed {text}");
    }
    ui.click("Anthropic · 2 accounts").unwrap();
    for msg in ui.into_messages().collect::<Vec<_>>() { test.send(msg); }
    let mut ui = iced_test::Simulator::new(usage::view(&test.app));
    assert!(ui.find("a•••@e•••.org").is_err());
    assert!(ui.find("Daily quota").is_err());
    assert!(ui.find("Email unavailable").is_ok());
    assert!(ui.find("Use a reset").is_err());
}

fn sidebar(app: &App) -> iced_test::Simulator<'_, Message> {
    iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(260.0, 400.0), omgui_ui_shell::shell::sidebar::view(app))
}

fn sidebar_click(app: &App, target: &str) -> Vec<Message> {
    let mut ui = sidebar(app);
    if ui.find(target).unwrap().visible_bounds().is_none() {
        let top = ui.find("OpenAI Codex").unwrap().visible_bounds().unwrap();
        ui.point_at(top.center());
        ui.simulate([iced::Event::Mouse(iced::mouse::Event::WheelScrolled {
            delta: iced::mouse::ScrollDelta::Pixels { x: 0.0, y: -400.0 },
        })]);
    }
    ui.click(target).unwrap();
    ui.into_messages().collect()
}

fn has_meter(ui: &mut iced_test::Simulator<'_, Message>, id: &str, meter: &str) -> bool {
    use iced_test::selector::Candidate;
    let entry = ui.find(iced::widget::Id::from(format!("usage-sidebar-{id}"))).unwrap().bounds();
    // Sibling rows can report the same percentage; scope each check to its own item.
    ui.find(|candidate: Candidate<'_>| match candidate {
        Candidate::Text { content, bounds, .. }
            if content == meter && entry.contains(bounds.center()) => Some(()),
        _ => None,
    }).is_ok()
}

fn assert_meters(ui: &mut iced_test::Simulator<'_, Message>, id: &str, meters: [&str; 2]) {
    for meter in meters {
        assert!(has_meter(ui, id, meter), "{id} is missing {meter}");
    }
}

fn toggle_summary(test: &mut TestApp) {
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(800.0, 900.0),
        omgui_ui_profiles::screens::profiles::activity_pins_view(&test.app));
    ui.click("Show highest usage in the sidebar").unwrap();
    for msg in ui.into_messages().collect::<Vec<_>>() { test.send(msg); }
}

#[test]
fn sidebar_usage_preserves_independent_provider_expansion_and_shows_each_window() {
    let mut test = TestApp::test("omp");
    test.app.profiles_mut().profile.sidebar_style = TilePresentation::Compact;
    let data = usage::parse(r#"{"reports":[
        {"provider":"openai-codex","metadata":{"email":"personal@example.net"},"limits":[{"window":{"id":"5h"},"amount":{"usedFraction":0}}]},
        {"provider":"openai-codex","metadata":{"email":"work@example.org"},"limits":[{"window":{"id":"7d"},"amount":{"usedFraction":0.91}}]},
        {"provider":"anthropic","metadata":{"email":"studio@example.org"},"limits":[
            {"window":{"id":"5h"},"amount":{"usedFraction":0.12}},{"window":{"id":"7d"},"amount":{"usedFraction":0.75}},
            {"window":{"id":"1d"},"amount":{"usedFraction":0.99}}]},
        {"provider":"anthropic","metadata":{"email":"billing@example.net"},"limits":[
            {"window":{"id":"5h"},"amount":{"usedFraction":0.42}},{"window":{"id":"7d"},"amount":{"usedFraction":0.17}}]}
    ]}"#).unwrap();
    test.send(Message::from(Msg::Loaded(Ok(data))));

    {
        let mut ui = sidebar(&test.app);
        assert_meters(&mut ui, "root", ["5h 42%", "7d 91%"]);
        for hidden in ["OpenAI Codex", "Anthropic", "Details"] { assert!(ui.find(hidden).is_err()); }
    }
    toggle_summary(&mut test);
    {
        let mut ui = sidebar(&test.app);
        assert!(ui.find("Usage").is_ok());
        for meter in ["5h 42%", "7d 91%", "5h —", "7d —"] { assert!(!has_meter(&mut ui, "root", meter)); }
    }
    for msg in sidebar_click(&test.app, "Usage") { test.send(msg); }
    {
        let mut ui = sidebar(&test.app);
        for meter in ["5h 42%", "7d 91%", "5h —", "7d —"] { assert!(!has_meter(&mut ui, "root", meter)); }
        assert_meters(&mut ui, "provider:openai-codex", ["5h 0%", "7d 91%"]);
        assert_meters(&mut ui, "provider:anthropic", ["5h 42%", "7d 75%"]);
        assert!(ui.find("Details").unwrap().visible_bounds().is_some());
        for hidden in ["p•••@e•••.net", "s•••@e•••.org"] { assert!(ui.find(hidden).is_err()); }
    }
    for msg in sidebar_click(&test.app, "OpenAI Codex") { test.send(msg); }
    {
        let mut ui = sidebar(&test.app);
        assert_meters(&mut ui, "account:openai-codex:0", ["5h 0%", "7d —"]);
        assert_meters(&mut ui, "account:openai-codex:1", ["5h —", "7d 91%"]);
        assert!(ui.find("s•••@e•••.org").is_err());
    }
    toggle_summary(&mut test);
    {
        let mut ui = sidebar(&test.app);
        assert_meters(&mut ui, "root", ["5h 42%", "7d 91%"]);
        assert_meters(&mut ui, "account:openai-codex:1", ["5h —", "7d 91%"]);
    }
    for msg in sidebar_click(&test.app, "Anthropic") { test.send(msg); }
    {
        let mut ui = sidebar(&test.app);
        assert_meters(&mut ui, "account:anthropic:0", ["5h 12%", "7d 75%"]);
        assert_meters(&mut ui, "account:anthropic:1", ["5h 42%", "7d 17%"]);
        assert!(ui.find("p•••@e•••.net").is_ok());
        for private in ["personal@example.net", "work@example.org", "studio@example.org", "billing@example.net", "Account 1", "Account 2"] {
            assert!(ui.find(private).is_err(), "the sidebar exposed {private}");
        }
    }
    for target in ["OpenAI Codex", "Usage"] {
        for msg in sidebar_click(&test.app, target) { test.send(msg); }
    }
    assert!(sidebar(&test.app).find("Anthropic").is_err());
    for msg in sidebar_click(&test.app, "Usage") { test.send(msg); }
    {
        let mut ui = sidebar(&test.app);
        assert!(ui.find("p•••@e•••.net").is_err());
        assert!(ui.find("b•••@e•••.net").is_ok());
    }
    for msg in sidebar_click(&test.app, "s•••@e•••.org") { test.send(msg); }
    assert_eq!(test.app.shell.windows.overlay, Some(Overlay::Usage));
}

#[test]
fn directory_usage_opens_the_full_report_without_the_profile_summary() {
    let mut test = TestApp::test("omp");
    let profile = &mut test.app.profiles_mut().profile;
    profile.chat_first = true;
    profile.sidebar_style = TilePresentation::Detailed;
    let data = usage::parse(r#"{"reports":[
        {"provider":"openai-codex","metadata":{"orgName":"Studio"},"limits":[
            {"window":{"id":"5h"},"amount":{"usedFraction":0.25}},
            {"window":{"id":"7d"},"amount":{"usedFraction":0.76}}]}
    ]}"#).unwrap();
    test.send(Message::from(Msg::Loaded(Ok(data))));
    {
        let mut ui = sidebar(&test.app);
        for target in ["Projects", "Sessions", "Configs", "Settings"] {
            assert!(ui.find(target).unwrap().visible_bounds().is_some(), "Directory lost {target}");
        }
        let list = ui.find("Projects").unwrap().visible_bounds().unwrap();
        ui.point_at(list.center());
        ui.simulate([iced::Event::Mouse(iced::mouse::Event::WheelScrolled {
            delta: iced::mouse::ScrollDelta::Pixels { x: 0.0, y: -400.0 },
        })]);
        assert!(ui.find("Recents").unwrap().visible_bounds().is_some(), "Recents remains reachable in the Directory list");
        assert_meters(&mut ui, "root", ["5h 25%", "7d 76%"]);
        assert!(ui.find("OpenAI Codex").is_err());
    }

    toggle_summary(&mut test);
    for target in ["Usage", "OpenAI Codex"] {
        for msg in sidebar_click(&test.app, target) { test.send(msg); }
        assert_eq!(test.app.shell.windows.overlay, None, "{target} should expand, not open the full report");
    }
    {
        let mut ui = sidebar(&test.app);
        for meter in ["5h 25%", "7d 76%", "5h —", "7d —"] {
            assert!(!has_meter(&mut ui, "root", meter));
        }
        for id in ["provider:openai-codex", "account:openai-codex:0"] {
            assert_meters(&mut ui, id, ["5h 25%", "7d 76%"]);
        }
        for target in ["Configs", "Settings"] {
            assert!(ui.find(target).unwrap().visible_bounds().is_some(), "Usage expansion hid {target}");
        }
    }

    for target in ["Studio", "Details"] {
        for msg in sidebar_click(&test.app, target) { test.send(msg); }
        assert_eq!(test.app.shell.windows.overlay, Some(Overlay::Usage));
        test.send(Message::from(Msg::Close));
    }
}

#[test]
fn sidebar_usage_scrolls_to_later_accounts_without_moving_commands() {
    let mut test = TestApp::test("omp");
    test.app.profiles_mut().profile.sidebar_style = TilePresentation::Compact;
    let reports: Vec<_> = (1..=30).map(|n| serde_json::json!({"provider":"anthropic","metadata":{"orgName":format!("Org {n}")}})).collect();
    let data = usage::parse(&serde_json::json!({"reports":reports}).to_string()).unwrap();
    test.send(Message::from(Msg::Loaded(Ok(data))));
    for target in ["Usage", "Anthropic"] {
        for msg in sidebar_click(&test.app, target) { test.send(msg); }
    }
    let mut ui = sidebar(&test.app);
    let first = ui.find("Org 1").unwrap().visible_bounds().unwrap();
    let commands = ui.find("Commands").unwrap().visible_bounds().unwrap();
    let usage = ui.find("Usage").unwrap().visible_bounds().unwrap();
    assert!(ui.find("Org 30").unwrap().visible_bounds().is_none());
    ui.point_at(first.center());
    ui.simulate([iced::Event::Mouse(iced::mouse::Event::WheelScrolled {
        delta: iced::mouse::ScrollDelta::Pixels { x: 0.0, y: -10_000.0 },
    })]);
    assert!(ui.find("Org 1").unwrap().visible_bounds().is_none());
    assert!(ui.find("Org 30").unwrap().visible_bounds().is_some());
    assert_eq!(ui.find("Usage").unwrap().visible_bounds(), Some(usage));
    assert_eq!(ui.find("Commands").unwrap().visible_bounds(), Some(commands));
    ui.click("Commands").unwrap();
    for msg in ui.into_messages().collect::<Vec<_>>() { test.send(msg); }
    assert!(test.app.shell.palette.is_open());
}
