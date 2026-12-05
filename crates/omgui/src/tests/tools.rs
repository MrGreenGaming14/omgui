//! Full-app tests of the tools feature (`omgui_ui_tools`).

use omgui_ui_tools::tools::StateAccess as _;
use omgui_ui_tools::tools::{self, Msg, Section, page};
use omgui_harness::plugins::{Action, ActionKind, Installed, Listing, Outcome, Plugin};

use crate::app::tests::TestApp;

fn slot<'a>(test: &'a TestApp, id: &str) -> &'a tools::plugins::Slot { test.app.tools().plugins.slot(id).expect("a listed harness") }
fn generations(test: &TestApp) -> [u64; 3] { tools::plugins::HARNESSES.map(|id| slot(test, id).generation) }
fn fetch(test: &TestApp, id: &str, cwd: &std::path::Path) -> Option<u64> { test.app.tools().plugins.fetch(id, cwd) }
fn listing(rows: &[&str], notices: &[&str]) -> Listing {
    Listing {
        rows: rows.iter().map(|id| Plugin { id: (*id).into(), name: (*id).into(), ..Plugin::default() }).collect(),
        notices: notices.iter().map(|notice| (*notice).into()).collect(),
    }
}
fn catalog(rows: &[&str]) -> Listing {
    Listing {
        rows: rows.iter().map(|id| Plugin { id: format!("{id}@team"), name: (*id).into(), catalog: Some("team".into()), ..Plugin::default() }).collect(),
        ..Listing::default()
    }
}
fn section(test: &mut TestApp) { drop(tools::update(&mut test.app, Msg::Section(Section::Plugins))); }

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
    section(&mut test);
    let plugin = |version: &str, scope| Plugin {
        id: "review@team".into(), name: "review".into(), catalog: Some("team".into()),
        version: Some(version.into()), scope, ..Plugin::default()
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
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
    for text in ["catalog team · version 1 · scope user", "catalog team · version 2", "No plugins installed", "Another catalog could not be read."] {
        assert!(ui.find(text).is_ok(), "missing {text}");
    }
}

#[test]
fn plugin_catalogs_start_collapsed_and_page_fifty_rows() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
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

#[test]
fn search_matches_description_and_publisher_across_collapsed_catalogs_and_keeps_names_apart() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    tools::plugins::listed(&mut test.app, "omp", 1, Listing::default());
    drop(tools::plugins::load(&mut test.app, "omp"));
    let rows = vec![
        Plugin { id: "review@team".into(), name: "review".into(), catalog: Some("team".into()), description: Some("Runs formal code reviews".into()), publisher: Some("Acme".into()), ..Plugin::default() },
        Plugin { id: "deploy@team".into(), name: "deploy".into(), catalog: Some("team".into()), description: Some("Ships releases".into()), ..Plugin::default() },
        Plugin { id: "review@other".into(), name: "review".into(), catalog: Some("other".into()), description: Some("A different review".into()), ..Plugin::default() },
    ];
    let cwd = test.app.tools().plugins.cwd.clone();
    let stamp = fetch(&test, "omp", &cwd).expect("the catalog fetch runs");
    tools::plugins::catalogs(&mut test.app, "omp", stamp, cwd, Listing { rows, ..Listing::default() });
    drop(tools::update(&mut test.app, Msg::Filter("formal".to_owned())));
    {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
        assert!(ui.find("review@team").is_ok(), "a description match appears from a collapsed catalog");
        assert!(ui.find("deploy").is_err(), "a non-matching row hides");
    }
    drop(tools::update(&mut test.app, Msg::Filter("acme".to_owned())));
    {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
        assert!(ui.find("review@team").is_ok(), "a publisher match appears too");
        assert!(ui.find("deploy").is_err(), "a non-matching publisher hides");
    }
    drop(tools::update(&mut test.app, Msg::Filter("review".to_owned())));
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
    assert!(ui.find("review@team").is_ok(), "same-named plugins in two catalogs keep their native ids");
    assert!(ui.find("review@other").is_ok(), "the other catalog's review is a different plugin");
}

#[test]
fn state_and_harness_filters_narrow_the_gallery() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    let installed = Plugin { id: "kept@team".into(), name: "kept".into(), catalog: Some("team".into()), installed: Installed::Yes { enabled: None }, ..Plugin::default() };
    tools::plugins::listed(&mut test.app, "codex", 1, Listing { rows: vec![installed], ..Listing::default() });
    tools::plugins::listed(&mut test.app, "claude", 1, listing(&["claude-only"], &[]));
    drop(tools::plugins::load(&mut test.app, "codex"));
    let rows = vec![Plugin { id: "available@team".into(), name: "available".into(), catalog: Some("team".into()), ..Plugin::default() }];
    let cwd = test.app.tools().plugins.cwd.clone();
    let stamp = fetch(&test, "codex", &cwd).expect("the catalog fetch runs");
    tools::plugins::catalogs(&mut test.app, "codex", stamp, cwd, Listing { rows, ..Listing::default() });
    drop(tools::update(&mut test.app, Msg::PluginsState(tools::plugins::StateFilter::Installed)));
    {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
        assert!(ui.find("kept").is_ok(), "an installed row stays");
        assert!(ui.find("available").is_err(), "an available catalog row hides");
    }
    drop(tools::update(&mut test.app, Msg::PluginsState(tools::plugins::StateFilter::Any)));
    drop(tools::update(&mut test.app, Msg::PluginsHarness(Some("codex".to_owned()))));
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
    assert!(ui.find("kept").is_ok(), "the chosen harness card stays");
    assert!(ui.find("claude-only").is_err(), "another harness card hides");
}

#[test]
fn opening_details_reads_nothing_and_cancelling_a_preview_runs_nothing() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    let plugin = Plugin { id: "review@team".into(), name: "review".into(), catalog: Some("team".into()), scope: Some("user".into()), ..Plugin::default() };
    tools::plugins::listed(&mut test.app, "claude", 1, Listing { rows: vec![plugin.clone()], ..Listing::default() });
    let cwd = test.app.tools().plugins.cwd.clone();
    let before = generations(&test);
    drop(tools::update(&mut test.app, Msg::PluginsDetails("claude", plugin.id.clone(), plugin.scope.clone())));
    let opened = test.app.tools().plugins.opened.clone().expect("the details panel opens");
    assert!(matches!(test.app.tools().plugins.detail(&opened), Some(tools::plugins::DetailState::Loading)), "details read once, in the background");
    assert_eq!(generations(&test), before, "opening details reloads no listing");
    assert_eq!(fetch(&test, "claude", &cwd), None, "opening details fetches no catalog");
    assert_eq!(fetch(&test, "omp", &cwd), None, "opening details fetches no omp catalog");

    let action = Action { harness: "omp".into(), kind: ActionKind::AddMarketplace, target: "owner/repo".into(), scope: None };
    drop(tools::update(&mut test.app, Msg::PluginsPreview(action)));
    assert!(test.app.tools().plugins.action.preview.is_some(), "the preview is planned");
    drop(tools::update(&mut test.app, Msg::PluginsCancel));
    let plugins = &test.app.tools().plugins;
    assert!(plugins.action.preview.is_none() && plugins.action.running.is_none() && plugins.action.outcome.is_none(), "cancel clears the preview and leaves no run state");
}

#[test]
fn a_failed_outcome_renders_as_failure_and_an_ok_outcome_reloads_native_state() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    let cwd = test.app.tools().plugins.cwd.clone();
    let action = Action { harness: "omp".into(), kind: ActionKind::AddMarketplace, target: "owner/repo".into(), scope: None };
    drop(tools::update(&mut test.app, Msg::PluginsPreview(action)));
    let id = test.app.tools().plugins.action.id;
    drop(tools::update(&mut test.app, Msg::PluginsConfirm(id)));
    let failed = Outcome {
        action: Action { harness: "omp".into(), kind: ActionKind::AddMarketplace, target: "owner/repo".into(), scope: None }, ok: false, summary: "omp could not add the marketplace (exit 1).".into(), code: Some(1),
        stdout: String::new(), stderr: "error: not a git repository".into(), reload: None,
    };
    drop(tools::update(&mut test.app, Msg::PluginsRan(id, failed)));
    assert_eq!(generations(&test), [2, 2, 2], "a result reloads the installed listings");
    assert!(fetch(&test, "omp", &cwd).is_some(), "a result refetches omp's catalogs");
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
    assert!(ui.find("✗").is_ok(), "a failure is marked as one");
    assert!(ui.find("omp could not add the marketplace (exit 1).").is_ok(), "the failure summary shows");
    assert!(ui.find("error: not a git repository").is_ok(), "stderr shows");
    assert!(ui.find("✓").is_err(), "a failure never renders as success");
}

#[test]
fn an_ok_outcome_also_reloads_native_state() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    let cwd = test.app.tools().plugins.cwd.clone();
    let action = Action { harness: "omp".into(), kind: ActionKind::AddMarketplace, target: "owner/repo".into(), scope: None };
    drop(tools::update(&mut test.app, Msg::PluginsPreview(action)));
    let id = test.app.tools().plugins.action.id;
    drop(tools::update(&mut test.app, Msg::PluginsConfirm(id)));
    drop(tools::update(&mut test.app, Msg::PluginsRan(id, Outcome {
        action: Action { harness: "omp".into(), kind: ActionKind::AddMarketplace, target: "owner/repo".into(), scope: None },
        ok: true, summary: "Added marketplace team.".into(), code: Some(0),
        stdout: String::new(), stderr: String::new(), reload: None,
    })));
    assert_eq!(generations(&test), [2, 2, 2]);
    assert!(fetch(&test, "omp", &cwd).is_some(), "an ok result refetches omp's catalogs");
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
    assert!(ui.find("✓").is_ok());
    assert!(ui.find("Added marketplace team.").is_ok());
}

#[test]
fn omp_without_marketplaces_explains_itself_and_offers_add_marketplace() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    tools::plugins::listed(&mut test.app, "omp", 1, Listing::default());
    {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
        assert!(ui.find("Add marketplace").is_ok(), "the harness action shows before catalogs load");
        assert!(ui.find("omp has no central plugin store. Add a marketplace you trust to browse its plugins.").is_err(), "nothing claims omp is empty before its catalogs load");
    }
    drop(tools::plugins::load(&mut test.app, "omp"));
    let cwd = test.app.tools().plugins.cwd.clone();
    let stamp = fetch(&test, "omp", &cwd).expect("the catalog fetch runs");
    tools::plugins::catalogs(&mut test.app, "omp", stamp, cwd, Listing { notices: vec![tools::plugins::NO_MARKETPLACES.into()], ..Listing::default() });
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
    assert!(ui.find("omp has no central plugin store. Add a marketplace you trust to browse its plugins.").is_ok());
    assert!(ui.find("Add marketplace").is_ok());
}

#[test]
fn a_running_action_rejects_new_actions_and_completions_from_another_id() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    let action = |target: &str| Action { harness: "omp".into(), kind: ActionKind::AddMarketplace, target: target.into(), scope: None };
    drop(tools::update(&mut test.app, Msg::PluginsPreview(action("owner/repo"))));
    let id = test.app.tools().plugins.action.id;
    drop(tools::update(&mut test.app, Msg::PluginsConfirm(id)));
    assert!(test.app.tools().plugins.action.running.is_some(), "the action is running");

    drop(tools::update(&mut test.app, Msg::PluginsMarketplaceOpen));
    assert!(!test.app.tools().plugins.marketplace.open, "Add marketplace is rejected while running");
    drop(tools::update(&mut test.app, Msg::PluginsMarketplaceSource("other/repo".into())));
    drop(tools::update(&mut test.app, Msg::PluginsMarketplaceSubmit));
    assert!(test.app.tools().plugins.action.preview.is_none(), "no second preview while running");
    drop(tools::update(&mut test.app, Msg::PluginsPreview(action("other/repo"))));
    assert!(test.app.tools().plugins.action.preview.is_none(), "a new capability preview is rejected while running");
    drop(tools::update(&mut test.app, Msg::PluginsConfirm(id + 1)));
    assert!(test.app.tools().plugins.action.running.is_some(), "a confirm for another id changes nothing");
    drop(tools::update(&mut test.app, Msg::PluginsRan(id + 1, Outcome {
        action: action("owner/repo"), ok: true, summary: "stale".into(), code: Some(0),
        stdout: String::new(), stderr: String::new(), reload: None,
    })));
    assert!(test.app.tools().plugins.action.running.is_some() && test.app.tools().plugins.action.outcome.is_none(), "another action's completion is ignored");
}

#[test]
fn a_workspace_change_invalidates_a_preview_even_when_plugins_are_hidden() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    let action = Action { harness: "omp".into(), kind: ActionKind::AddMarketplace, target: "owner/repo".into(), scope: None };
    drop(tools::update(&mut test.app, Msg::PluginsPreview(action)));
    assert!(test.app.tools().plugins.action.preview.is_some());
    let before = generations(&test);
    test.app.tools_mut().section = Section::Builtin;
    test.app.shell.workspace.cwd = test.dir.path().join("elsewhere");
    drop(tools::plugins::cwd_changed(&mut test.app));
    assert!(test.app.tools().plugins.action.preview.is_none(), "a hidden Plugins section still drops the stale preview");
    assert_eq!(generations(&test), before, "the hidden section starts no listing refresh");
}

#[test]
fn confirm_rejects_a_preview_from_another_cwd_and_completion_reloads_the_live_cwd() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    let first = test.app.tools().plugins.cwd.clone();
    tools::plugins::listed(&mut test.app, "omp", 1, Listing::default());
    drop(tools::plugins::load(&mut test.app, "omp"));
    let stamp = fetch(&test, "omp", &first).expect("the first catalog fetch runs");
    tools::plugins::catalogs(&mut test.app, "omp", stamp, first.clone(), Listing::default());
    let action = || Action { harness: "omp".into(), kind: ActionKind::AddMarketplace, target: "owner/repo".into(), scope: None };

    drop(tools::update(&mut test.app, Msg::PluginsPreview(action())));
    let stale = test.app.tools().plugins.action.id;
    test.app.shell.workspace.cwd = test.dir.path().join("moved");
    drop(tools::update(&mut test.app, Msg::PluginsConfirm(stale)));
    assert!(test.app.tools().plugins.action.preview.is_none() && test.app.tools().plugins.action.running.is_none(), "a preview from another cwd never runs");
    assert!(test.app.tools().plugins.action.error.is_some(), "the mismatch explains itself");

    let live = test.dir.path().join("live");
    test.app.tools_mut().section = Section::Plugins;
    test.app.shell.workspace.cwd = live.clone();
    drop(tools::plugins::refresh(&mut test.app));
    tools::plugins::listed(&mut test.app, "omp", 2, Listing::default());
    drop(tools::plugins::load(&mut test.app, "omp"));
    let stamp = fetch(&test, "omp", &live).expect("the live catalog fetch runs");
    tools::plugins::catalogs(&mut test.app, "omp", stamp, live.clone(), Listing::default());

    drop(tools::update(&mut test.app, Msg::PluginsPreview(action())));
    let id = test.app.tools().plugins.action.id;
    drop(tools::update(&mut test.app, Msg::PluginsConfirm(id)));
    let generations_before = generations(&test);
    test.app.shell.workspace.cwd = test.dir.path().join("moved-again");
    drop(tools::update(&mut test.app, Msg::PluginsRan(id, Outcome {
        action: action(), ok: true, summary: "Added.".into(), code: Some(0), stdout: String::new(), stderr: String::new(), reload: None,
    })));
    let now = test.app.shell.workspace.cwd.clone();
    assert_eq!(test.app.tools().plugins.cwd, now, "the refresh follows the live workspace");
    assert_ne!(generations(&test), generations_before, "the live workspace's installed listings reload");
    assert!(fetch(&test, "omp", &now).is_some(), "the live workspace's omp catalogs reload");
    assert!(test.app.tools().plugins.catalogs("omp", &live).is_none(), "the confirm workspace's omp catalog cache is dropped too");
}

#[test]
fn show_more_extends_a_search_auto_expanded_catalog_from_its_first_page() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    tools::plugins::listed(&mut test.app, "omp", 1, Listing::default());
    drop(tools::plugins::load(&mut test.app, "omp"));
    let rows = (0..120).map(|i| Plugin { id: format!("plugin-{i:03}@team"), name: format!("plugin-{i:03}"), catalog: Some("team".into()), ..Plugin::default() }).collect();
    let cwd = test.app.tools().plugins.cwd.clone();
    let stamp = fetch(&test, "omp", &cwd).expect("the catalog fetch runs");
    tools::plugins::catalogs(&mut test.app, "omp", stamp, cwd, Listing { rows, ..Listing::default() });
    drop(tools::update(&mut test.app, Msg::Filter("plugin".to_owned())));
    {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
        assert!(ui.find("plugin-049").is_ok());
        assert!(ui.find("plugin-050").is_err(), "the auto-expanded page starts at 50");
        assert!(ui.find("Show 50 more (70 left)").is_ok());
    }
    drop(tools::update(&mut test.app, Msg::PluginsMoreCatalog("omp", "team".to_owned())));
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
    assert!(ui.find("plugin-050").is_ok(), "Show more opens the next page");
    assert!(ui.find("plugin-099").is_ok());
    assert!(ui.find("plugin-100").is_err());
    assert!(ui.find("Show 20 more (20 left)").is_ok());
}
