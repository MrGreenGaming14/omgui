//! Full-app tests of the tools feature (`omgui_ui_tools`).

use omgui_ui_tools::tools::StateAccess as _;
use omgui_ui_tools::tools::{self, Msg, Section, page};
use omgui_harness::plugins::{Listing, Plugin};

use crate::app::tests::TestApp;

fn slot<'a>(test: &'a TestApp, id: &str) -> &'a tools::plugins::Slot { test.app.tools().plugins.slot(id).expect("a listed harness") }
fn generations(test: &TestApp) -> [u64; 3] { tools::plugins::HARNESSES.map(|id| slot(test, id).generation) }
fn fetch(test: &TestApp, id: &str, cwd: &std::path::Path) -> Option<u64> { test.app.tools().plugins.fetch(id, cwd) }
fn listing(rows: &[&str], notices: &[&str]) -> Listing {
    Listing {
        rows: rows.iter().map(|id| Plugin { id: (*id).into(), name: (*id).into(), catalog: None, version: None, scope: None }).collect(),
        notices: notices.iter().map(|notice| (*notice).into()).collect(),
    }
}
fn catalog(rows: &[&str]) -> Listing {
    Listing {
        rows: rows.iter().map(|id| Plugin { id: format!("{id}@team"), name: (*id).into(), catalog: Some("team".into()), ..Plugin::default() }).collect(),
        ..Listing::default()
    }
}

#[test]
fn selecting_plugins_starts_a_fresh_listing_with_the_tools_pane_closed() {
    let mut test = crate::app::tests::TestApp::test("fake");
    if let Some((pane, index)) = test.app.shell.tiles.find("tools") {
        assert_eq!(test.app.shell.tiles.close(pane, index).as_deref(), Some("tools"));
    }
    assert!(!test.app.shell.tiles.contains("tools"));
    drop(omgui_ui_core::commands::run(&mut test.app, "tools.plugins"));
    assert!(test.app.shell.tiles.rendered("tools"));
    assert_eq!(generations(&test), [1, 1, 1]);
    assert_eq!(test.app.tools().plugins.cwd, test.app.shell.workspace.cwd);
    for id in tools::plugins::HARNESSES {
        assert!(slot(&test, id).loading && slot(&test, id).installed.is_none(), "{id} is invalidated before the read");
    }
}

#[test]
fn workspace_folder_and_project_moves_restart_plugins_only_on_real_cwd_changes() {
    let mut test = crate::app::tests::TestApp::test("fake");
    test.app.tools_mut().section = Section::Plugins;
    let roots = [test.dir.path().join("a"), test.dir.path().join("b")];
    drop(crate::shell::workspace::set_folder(&mut test.app, roots[0].clone()));
    assert_eq!(generations(&test), [1, 1, 1]);
    assert_eq!(test.app.tools().plugins.cwd, roots[0]);
    drop(crate::shell::workspace::set_folder(&mut test.app, roots[0].clone()));
    assert_eq!(generations(&test), [1, 1, 1], "setting the same folder is not a move");
    drop(crate::shell::workspace::activate_project(&mut test.app, "p".to_owned(), Some(roots[1].clone())));
    assert_eq!(generations(&test), [2, 2, 2]);
    assert_eq!(test.app.tools().plugins.cwd, roots[1]);
    drop(crate::shell::workspace::activate_project(&mut test.app, "p".to_owned(), Some(roots[1].clone())));
    assert_eq!(generations(&test), [2, 2, 2], "reactivating the same project and folder is not a move");
    test.app.tools_mut().section = Section::Builtin;
    drop(crate::shell::workspace::set_folder(&mut test.app, roots[0].clone()));
    assert_eq!(generations(&test), [2, 2, 2], "an inactive Plugins section is not listed");
    assert_eq!(test.app.shell.workspace.cwd, roots[0]);
}

#[test]
fn stale_and_partial_results_never_replace_a_newer_listing() {
    let mut test = crate::app::tests::TestApp::test("fake");
    test.app.tools_mut().section = Section::Plugins;
    drop(tools::plugins::refresh(&mut test.app));
    let stale = generations(&test);
    drop(tools::plugins::refresh(&mut test.app));
    assert_eq!(generations(&test), [2, 2, 2]);
    tools::plugins::listed(&mut test.app, "codex", stale[0], listing(&["old"], &[]));
    tools::plugins::listed(&mut test.app, "claude", stale[1], listing(&[], &["old error"]));
    assert!(slot(&test, "codex").installed.is_none() && slot(&test, "codex").loading, "a stale success is dropped");
    assert!(slot(&test, "claude").installed.is_none() && slot(&test, "claude").loading, "a stale failure is dropped");
    tools::plugins::listed(&mut test.app, "codex", 2, listing(&["new"], &[]));
    assert_eq!(slot(&test, "codex").installed.as_ref().expect("the current listing").rows[0].id, "new");
    assert!(!slot(&test, "codex").loading);
    tools::plugins::listed(&mut test.app, "claude", 2, listing(&[], &["unsupported version"]));
    let claude = slot(&test, "claude").installed.as_ref().expect("the current listing");
    assert_eq!(claude.notices, ["unsupported version"]);
    assert!(claude.rows.is_empty());
    assert!(slot(&test, "codex").installed.is_some() && slot(&test, "omp").loading, "one harness's failure keeps the others");
    let roots = [test.dir.path().join("a"), test.dir.path().join("b")];
    test.app.shell.workspace.cwd = roots[1].clone();
    drop(tools::plugins::refresh(&mut test.app));
    let b = generations(&test);
    test.app.shell.workspace.cwd = roots[0].clone();
    drop(tools::plugins::refresh(&mut test.app));
    tools::plugins::listed(&mut test.app, "codex", b[0], listing(&["b"], &[]));
    assert!(slot(&test, "codex").installed.is_none(), "A → B → A drops B's result");
    let current = generations(&test)[0];
    tools::plugins::listed(&mut test.app, "codex", current, listing(&["a"], &[]));
    assert_eq!(slot(&test, "codex").installed.as_ref().expect("the newest listing").rows[0].id, "a");
    assert_eq!(test.app.tools().plugins.cwd, roots[0]);
}

#[test]
fn opening_and_refreshing_plugins_starts_no_catalog_download() {
    let mut test = crate::app::tests::TestApp::test("fake");
    drop(omgui_ui_core::commands::run(&mut test.app, "tools.plugins"));
    drop(tools::update(&mut test.app, Msg::PluginsRefresh));
    assert_eq!(generations(&test), [2, 2, 2]);
    for id in tools::plugins::HARNESSES {
        assert!(!test.app.tools().plugins.fetching(id), "{id} downloads no catalog on open or Refresh");
        assert!(test.app.tools().plugins.shown_catalogs(id).is_none());
    }
}

#[test]
fn plugin_catalogs_are_cached_per_workspace_and_stale_results_are_dropped() {
    let mut test = crate::app::tests::TestApp::test("fake");
    let roots = [test.dir.path().join("a"), test.dir.path().join("b")];
    test.app.tools_mut().section = Section::Plugins;
    test.app.shell.workspace.cwd = roots[0].clone();
    drop(tools::plugins::refresh(&mut test.app));
    drop(tools::plugins::load(&mut test.app, "claude"));
    let a = fetch(&test, "claude", &roots[0]).expect("A's fetch runs");

    test.app.shell.workspace.cwd = roots[1].clone();
    drop(tools::plugins::refresh(&mut test.app));
    assert!(!test.app.tools().plugins.fetching("claude"), "A's running fetch is not shown in B");
    drop(tools::plugins::load(&mut test.app, "claude"));
    let b = fetch(&test, "claude", &roots[1]).expect("B's fetch runs");
    tools::plugins::catalogs(&mut test.app, "claude", a, roots[0].clone(), catalog(&["a"]));
    assert!(test.app.tools().plugins.catalogs("claude", &roots[0]).is_some(), "B's fetch does not discard A's");
    tools::plugins::catalogs(&mut test.app, "claude", a, roots[1].clone(), catalog(&["stale"]));
    assert!(test.app.tools().plugins.catalogs("claude", &roots[1]).is_none(), "a result with another fetch's stamp is dropped");
    assert!(test.app.tools().plugins.fetching("claude"));
    drop(tools::update(&mut test.app, Msg::PluginsRefresh));
    let refreshed = fetch(&test, "claude", &roots[1]).expect("Refresh restarts a running fetch");
    tools::plugins::catalogs(&mut test.app, "claude", b, roots[1].clone(), catalog(&["old"]));
    assert!(test.app.tools().plugins.catalogs("claude", &roots[1]).is_none(), "Refresh drops the fetch it replaced");
    tools::plugins::catalogs(&mut test.app, "claude", refreshed, roots[1].clone(), catalog(&["b"]));
    assert!(test.app.tools().plugins.catalogs("claude", &roots[1]).is_some());
    drop(tools::update(&mut test.app, Msg::PluginsToggleCatalog("claude", "team".to_owned())));

    test.app.shell.workspace.cwd = roots[0].clone();
    drop(tools::plugins::refresh(&mut test.app));
    assert_eq!(fetch(&test, "claude", &roots[0]), None, "a workspace move fetches no catalogs");
    assert!(test.app.tools().plugins.shown_catalogs("claude").is_some(), "A's cache is reused without a fetch");
    assert_eq!(test.app.tools().plugins.shown("claude", "team"), None, "B's expanded catalog stays collapsed in A");
}

#[test]
fn plugin_view_keeps_installed_empty_and_available_partial_states_distinct() {
    let mut test = crate::app::tests::TestApp::test("fake");
    drop(tools::update(&mut test.app, Msg::Section(Section::Plugins)));
    let plugin = |version: &str, scope| Plugin {
        id: "review@team".into(), name: "review".into(), catalog: Some("team".into()),
        version: Some(version.into()), scope,
    };
    let mut omp = listing(&[], &[]);
    omp.rows.push(plugin("1", Some("user".into())));
    tools::plugins::listed(&mut test.app, "omp", 1, omp);
    tools::plugins::listed(&mut test.app, "claude", 1, Listing::default());
    drop(tools::plugins::load(&mut test.app, "claude"));
    let mut available = Listing::default();
    available.rows.push(plugin("2", None));
    available.notices.push("Another catalog could not be read.".into());
    let cwd = test.app.tools().plugins.cwd.clone();
    let stamp = fetch(&test, "claude", &cwd).expect("the catalog fetch runs");
    tools::plugins::catalogs(&mut test.app, "claude", stamp, cwd, available);
    drop(tools::update(&mut test.app, Msg::PluginsToggleCatalog("claude", "team".to_owned())));
    let view = page::view(&test.app);
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), view);
    for text in ["catalog team · version 1 · scope user", "catalog team · version 2", "No plugins installed", "Another catalog could not be read."] {
        assert!(ui.find(text).is_ok(), "missing {text}");
    }
}

#[test]
fn plugin_catalogs_start_collapsed_and_page_fifty_rows() {
    let mut test = crate::app::tests::TestApp::test("fake");
    drop(tools::update(&mut test.app, Msg::Section(Section::Plugins)));
    tools::plugins::listed(&mut test.app, "omp", 1, Listing::default());
    drop(tools::plugins::load(&mut test.app, "omp"));
    let rows = (0..120).map(|i| Plugin { id: format!("plugin-{i:03}@team"), name: format!("plugin-{i:03}"), catalog: Some("team".into()), ..Plugin::default() }).collect();
    let cwd = test.app.tools().plugins.cwd.clone();
    let stamp = fetch(&test, "omp", &cwd).expect("the catalog fetch runs");
    tools::plugins::catalogs(&mut test.app, "omp", stamp, cwd, Listing { rows, ..Listing::default() });
    {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
        assert!(ui.find("120 plugins").is_ok(), "the catalog row carries its count");
        assert!(ui.find("plugin-000").is_err(), "catalogs start collapsed");
        assert!(ui.find("plugin-000@team").is_err(), "no plugin rows render while collapsed");
    }
    drop(tools::update(&mut test.app, Msg::PluginsToggleCatalog("omp", "team".to_owned())));
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
    assert!(ui.find("plugin-000").is_ok(), "the expanded catalog shows its first rows");
    assert!(ui.find("plugin-049").is_ok());
    assert!(ui.find("plugin-050").is_err(), "only 50 rows are shown");
    assert!(ui.find("Show 50 more (70 left)").is_ok(), "the rest waits behind one more button");
}
