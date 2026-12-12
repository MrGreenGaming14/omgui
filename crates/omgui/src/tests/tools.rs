//! Full-app tests of the tools feature (`omgui_ui_tools`).

use omgui_ui_tools::tools::StateAccess as _;
use omgui_ui_tools::tools::{self, Msg, Section, page};
use omgui_harness::plugins::{Action, ActionKind, Details, Installed, Listing, Outcome, Plugin};

use crate::app::tests::TestApp;

fn slot<'a>(test: &'a TestApp, id: &str) -> &'a tools::plugins::Slot { test.app.tools().plugins.slot(id).expect("a listed harness") }
fn generations(test: &TestApp) -> [u64; 4] { tools::plugins::HARNESSES.map(|id| slot(test, id).generation) }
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
fn failed_stdio_server_add_preserves_the_form_and_values_for_retry() {
    use iced_test::selector::Candidate;
    use omgui_ui_core::app::{Message, Shared};

    let mut test = TestApp::test("fake");
    let registry = test.runtime.block_on(omgui_mcp::Registry::open(
        test.app.services.config.clone(), test.app.services.node.mcp.clone(),
    )).unwrap();
    test.send(Message::from(Msg::ServersOpened(Shared(std::sync::Arc::new(registry)))));
    test.send(Message::from(Msg::Section(Section::Servers)));
    test.send(Message::from(Msg::FormOpen(true)));
    let command = format!("\"{}\"", test.dir.path().join("missing-mcp-executable").display());
    test.send(Message::from(Msg::FormEdit(true, "name", "unavailable-server".into())));
    test.send(Message::from(Msg::FormEdit(true, "command", command.clone())));

    fn assert_rejected(test: &TestApp, name: &str) {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1000.0, 700.0),
            tools::view_tab(&test.app, "tools").unwrap());
        ui.find("Cancel").expect("the form remains open");
        let prefix = format!("Can't add {name}: ");
        ui.find(|candidate: Candidate<'_>| match candidate {
            Candidate::Text { content, .. } if content.starts_with(&prefix) => Some(()),
            _ => None,
        }).expect("the real registry error appears in the form");
        assert!(!test.app.services.config.load().unwrap().mcp_servers.contains_key(name));
    }

    test.send(Message::from(Msg::FormSubmit(true)));
    assert_rejected(&test, "unavailable-server");
    test.send(Message::from(Msg::FormEdit(true, "name", "retry-same-command".into())));
    test.send(Message::from(Msg::FormSubmit(true)));
    assert_rejected(&test, "retry-same-command");

    let late = tools::update(&mut test.app, Msg::FormSubmit(true));
    test.send(Message::from(Msg::FormCancel(true)));
    test.send(Message::from(Msg::FormOpen(true)));
    test.send(Message::from(Msg::FormEdit(true, "name", "new-draft".into())));
    test.send(Message::from(Msg::FormEdit(true, "command", command)));
    test.run(late);
    test.send(Message::from(Msg::FormSubmit(true)));
    assert_rejected(&test, "new-draft");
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
    assert_eq!(generations(&test), [1; 4]);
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
    drop(omgui_ui_shell::shell::workspace::set_folder(&mut test.app, roots[0].clone()));
    assert_eq!(generations(&test), [1; 4]);
    assert_eq!(test.app.tools().plugins.cwd, roots[0]);
    drop(omgui_ui_shell::shell::workspace::set_folder(&mut test.app, roots[0].clone()));
    assert_eq!(generations(&test), [1; 4], "setting the same folder is not a move");
    drop(omgui_ui_shell::shell::workspace::activate_project(&mut test.app, "p".to_owned(), Some(roots[1].clone())));
    assert_eq!(generations(&test), [2; 4]);
    assert_eq!(test.app.tools().plugins.cwd, roots[1]);
    drop(omgui_ui_shell::shell::workspace::activate_project(&mut test.app, "p".to_owned(), Some(roots[1].clone())));
    assert_eq!(generations(&test), [2; 4], "reactivating the same project and folder is not a move");
    test.app.tools_mut().section = Section::Builtin;
    drop(omgui_ui_shell::shell::workspace::set_folder(&mut test.app, roots[0].clone()));
    assert_eq!(generations(&test), [2; 4], "an inactive Plugins section is not listed");
    assert_eq!(test.app.shell.workspace.cwd, roots[0]);
}

#[test]
fn stale_and_partial_results_never_replace_a_newer_listing() {
    let mut test = crate::app::tests::TestApp::test("fake");
    test.app.tools_mut().section = Section::Plugins;
    drop(tools::plugins::refresh(&mut test.app));
    let stale = generations(&test);
    drop(tools::plugins::refresh(&mut test.app));
    assert_eq!(generations(&test), [2; 4]);
    drop(tools::plugins::listed(&mut test.app, "codex", stale[0], listing(&["old"], &[])));
    drop(tools::plugins::listed(&mut test.app, "claude", stale[1], listing(&[], &["old error"])));
    assert!(slot(&test, "codex").installed.is_none() && slot(&test, "codex").loading, "a stale success is dropped");
    assert!(slot(&test, "claude").installed.is_none() && slot(&test, "claude").loading, "a stale failure is dropped");
    drop(tools::plugins::listed(&mut test.app, "codex", 2, listing(&["new"], &[])));
    assert_eq!(slot(&test, "codex").installed.as_ref().expect("the current listing").rows[0].id, "new");
    assert!(!slot(&test, "codex").loading);
    drop(tools::plugins::listed(&mut test.app, "claude", 2, listing(&[], &["unsupported version"])));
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
    drop(tools::plugins::listed(&mut test.app, "codex", b[0], listing(&["b"], &[])));
    assert!(slot(&test, "codex").installed.is_none(), "A → B → A drops B's result");
    let current = generations(&test)[0];
    drop(tools::plugins::listed(&mut test.app, "codex", current, listing(&["a"], &[])));
    assert_eq!(slot(&test, "codex").installed.as_ref().expect("the newest listing").rows[0].id, "a");
    assert_eq!(test.app.tools().plugins.cwd, roots[0]);
}

#[test]
fn opening_and_refreshing_plugins_starts_no_catalog_download() {
    let mut test = crate::app::tests::TestApp::test("fake");
    drop(omgui_ui_core::commands::run(&mut test.app, "tools.plugins"));
    drop(tools::update(&mut test.app, Msg::PluginsRefresh));
    assert_eq!(generations(&test), [2; 4]);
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
    drop(tools::plugins::listed(&mut test.app, "omp", 1, omp));
    drop(tools::plugins::listed(&mut test.app, "claude", 1, Listing::default()));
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
    drop(tools::plugins::listed(&mut test.app, "omp", 1, Listing::default()));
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
    drop(tools::plugins::listed(&mut test.app, "omp", 1, Listing::default()));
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
    drop(tools::plugins::listed(&mut test.app, "codex", 1, Listing { rows: vec![installed], ..Listing::default() }));
    drop(tools::plugins::listed(&mut test.app, "claude", 1, listing(&["claude-only"], &[])));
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
    drop(tools::plugins::listed(&mut test.app, "claude", 1, Listing { rows: vec![plugin.clone()], ..Listing::default() }));
    let cwd = test.app.tools().plugins.cwd.clone();
    let before = generations(&test);
    drop(tools::update(&mut test.app, Msg::PluginsDetails("claude", plugin.id.clone(), plugin.scope.clone())));
    let opened = test.app.tools().plugins.opened.clone().expect("the details panel opens");
    assert!(matches!(test.app.tools().plugins.detail(&opened), Some(tools::plugins::DetailState::Loading(_))), "details read once, in the background");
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
fn a_preview_error_replaces_the_previous_preview_and_result() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    let plugin = Plugin { id: "review@team".into(), name: "review".into(), catalog: Some("team".into()), scope: Some("project".into()), installed: Installed::Yes { enabled: Some(true) }, ..Plugin::default() };
    drop(tools::plugins::listed(&mut test.app, "omp", 1, Listing { rows: vec![plugin.clone()], ..Listing::default() }));
    let remove = tools::plugins::action_for("omp", &plugin, ActionKind::Remove);
    drop(tools::update(&mut test.app, Msg::PluginsPreview(remove.clone())));
    assert!(test.app.tools().plugins.action.preview.is_some(), "the remove is planned");
    let id = test.app.tools().plugins.action.id;
    drop(tools::update(&mut test.app, Msg::PluginsConfirm(id)));
    drop(tools::update(&mut test.app, Msg::PluginsRan(id, Outcome {
        action: remove, ok: true, summary: "Removed review@team from omp at project scope.".into(), code: Some(0),
        stdout: String::new(), stderr: String::new(), reload: None,
    })));
    assert!(test.app.tools().plugins.action.outcome.is_some(), "the result is kept");
    let bad = Action { harness: "omp".into(), kind: ActionKind::Remove, target: "bad id".into(), scope: Some("project".into()) };
    drop(tools::update(&mut test.app, Msg::PluginsPreview(bad)));
    let action = &test.app.tools().plugins.action;
    assert!(action.preview.is_none(), "the earlier preview is gone");
    assert!(action.outcome.is_none(), "the earlier result is gone");
    assert!(action.error.is_some(), "the planning error is shown");
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
    assert!(ui.find("`bad id` is not a plugin id. Use name@marketplace.").is_ok(), "the error replaces the card");
    assert!(ui.find("Removed review@team from omp at project scope.").is_err(), "the old result hides");
    assert!(ui.find("Confirm").is_err(), "the old preview can no longer be confirmed");
}

#[test]
fn a_workspace_change_drops_the_install_scope_choice_even_off_the_plugins_section() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    let plugin = Plugin { id: "review@team".into(), name: "review".into(), catalog: Some("team".into()), ..Plugin::default() };
    drop(tools::plugins::listed(&mut test.app, "omp", 1, Listing { rows: vec![plugin.clone()], ..Listing::default() }));
    let install = tools::plugins::action_for("omp", &plugin, ActionKind::Install);
    drop(tools::update(&mut test.app, Msg::PluginsScope(install)));
    assert!(test.app.tools().plugins.pending.is_some(), "the install asks for a scope");
    test.app.tools_mut().section = Section::Builtin;
    drop(tools::plugins::cwd_changed(&mut test.app));
    assert!(test.app.tools().plugins.pending.is_none(), "a workspace change drops the unfinished scope choice");
}

#[test]
fn a_refresh_reopens_details_with_a_new_stamp_and_ignores_the_old_completion() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    let plugin = Plugin { id: "review@team".into(), name: "review".into(), catalog: Some("team".into()), scope: Some("project".into()), installed: Installed::Yes { enabled: Some(true) }, ..Plugin::default() };
    drop(tools::plugins::listed(&mut test.app, "omp", 1, Listing { rows: vec![plugin.clone()], ..Listing::default() }));
    drop(tools::update(&mut test.app, Msg::PluginsDetails("omp", plugin.id.clone(), plugin.scope.clone())));
    let key = test.app.tools().plugins.opened.clone().expect("the details panel opens");
    let first = test.app.tools().plugins.detail_stamp(&key).expect("the first read is pending");
    let remove = tools::plugins::action_for("omp", &plugin, ActionKind::Remove);
    drop(tools::update(&mut test.app, Msg::PluginsPreview(remove.clone())));
    let id = test.app.tools().plugins.action.id;
    drop(tools::update(&mut test.app, Msg::PluginsConfirm(id)));
    drop(tools::update(&mut test.app, Msg::PluginsRan(id, Outcome {
        action: remove, ok: true, summary: "Removed review@team from omp at project scope.".into(), code: Some(0),
        stdout: String::new(), stderr: String::new(), reload: None,
    })));
    assert_eq!(test.app.tools().plugins.opened.as_ref(), Some(&key), "the panel stays open through the refresh");
    drop(tools::plugins::listed(&mut test.app, "omp", 2, Listing { rows: vec![plugin.clone()], ..Listing::default() }));
    let second = test.app.tools().plugins.detail_stamp(&key).expect("the refresh re-reads the row");
    assert_ne!(first, second, "the refresh starts a new read");
    tools::plugins::details_loaded(&mut test.app, key.clone(), first, Details { components: Ok(Vec::new()), warnings: vec!["stale".into()], ..Details::default() });
    assert!(matches!(test.app.tools().plugins.detail(&key), Some(tools::plugins::DetailState::Loading(_))), "the replaced read's completion is ignored");
    tools::plugins::details_loaded(&mut test.app, key.clone(), second, Details { components: Ok(Vec::new()), warnings: vec!["fresh".into()], ..Details::default() });
    let details = test.app.tools().plugins.origin_details(&key).expect("the current read is kept");
    assert_eq!(details.warnings, ["fresh"], "only the current completion lands");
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
    assert_eq!(generations(&test), [2; 4], "a result reloads the installed listings");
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
    assert_eq!(generations(&test), [2; 4]);
    assert!(fetch(&test, "omp", &cwd).is_some(), "an ok result refetches omp's catalogs");
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
    assert!(ui.find("✓").is_ok());
    assert!(ui.find("Added marketplace team.").is_ok());
}

#[test]
fn omp_without_marketplaces_explains_itself_and_offers_add_marketplace() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    drop(tools::plugins::listed(&mut test.app, "omp", 1, Listing::default()));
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
fn antigravity_catalog_id_uses_the_native_preview_without_loading_a_catalog() {
    let mut test = TestApp::test("antigravity");
    section(&mut test);
    let executable = test.dir.path().join("agy-fixture");
    omgui_util::exec::write_executable(&executable, "#!/bin/sh\nexit 1\n").unwrap();
    test.app.services.harnesses.add_adapter(std::sync::Arc::new(test.harness.clone()), "Antigravity", true, None, Some(executable));
    drop(tools::plugins::listed(&mut test.app, "antigravity", 1, listing(&[], &["Missing agy"])));
    drop(tools::update(&mut test.app, Msg::PluginsMarketplaceOpen("antigravity")));
    assert!(test.app.tools().plugins.marketplace.open.is_none(), "unavailable inventory cannot start a native install");
    drop(tools::plugins::listed(&mut test.app, "antigravity", 1, Listing::default()));
    let id = "review@antigravity-plugins-partners";
    {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
        assert!(ui.find("Open official Marketplace").is_ok());
        assert!(ui.find("Install by catalog ID").is_ok());
    }
    for source in [id, "agy plugin install review@antigravity-plugins-partners"] {
        drop(tools::update(&mut test.app, Msg::PluginsMarketplaceOpen("antigravity")));
        drop(tools::update(&mut test.app, Msg::PluginsMarketplaceSource(source.into())));
        drop(tools::update(&mut test.app, Msg::PluginsMarketplaceSubmit));
        let state = &test.app.tools().plugins;
        if source == id {
            let preview = state.action.preview.as_ref().expect("the exact native install preview");
            assert!(preview.command().ends_with(&format!("plugin install {id}")));
            assert!(preview.effects()[0].contains("Partner catalog") && preview.effects()[0].contains("every project"));
            assert!(state.pending.is_none() && state.action.running.is_none());
        } else {
            assert!(state.marketplace.error.is_some() && state.action.preview.is_none());
        }
    }
    assert!(!test.app.tools().plugins.fetching("antigravity"));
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

    drop(tools::update(&mut test.app, Msg::PluginsMarketplaceOpen("omp")));
    assert!(test.app.tools().plugins.marketplace.open.is_none(), "Add marketplace is rejected while running");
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
    drop(tools::plugins::listed(&mut test.app, "omp", 1, Listing::default()));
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
    drop(tools::plugins::listed(&mut test.app, "omp", 2, Listing::default()));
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
    drop(tools::plugins::listed(&mut test.app, "omp", 1, Listing::default()));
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

#[test]
fn install_asks_for_a_scope_before_previewing_and_cancel_leaves_no_state() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    let plugin = Plugin { id: "review@team".into(), name: "review".into(), catalog: Some("team".into()), ..Plugin::default() };
    drop(tools::plugins::listed(&mut test.app, "omp", 1, Listing::default()));
    drop(tools::plugins::load(&mut test.app, "omp"));
    let cwd = test.app.tools().plugins.cwd.clone();
    let stamp = fetch(&test, "omp", &cwd).expect("the catalog fetch runs");
    tools::plugins::catalogs(&mut test.app, "omp", stamp, cwd, Listing { rows: vec![plugin.clone()], ..Listing::default() });
    drop(tools::update(&mut test.app, Msg::PluginsDetails("omp", plugin.id.clone(), plugin.scope.clone())));
    let key = test.app.tools().plugins.opened.clone().expect("the details panel opens");
    let stamp = test.app.tools().plugins.detail_stamp(&key).expect("the details read is pending");
    tools::plugins::details_loaded(&mut test.app, key, stamp, Details {
        components: Err("Unknown until installed: the bundle is not on this computer.".into()),
        warnings: vec!["Adds a hook that runs on every prompt.".into()],
        ..Details::default()
    });
    let install = tools::plugins::action_for("omp", &plugin, ActionKind::Install);
    assert!(install.scope.is_none(), "the install action leaves the scope to the chooser");
    drop(tools::update(&mut test.app, Msg::PluginsDetails("omp", plugin.id.clone(), plugin.scope.clone())));
    assert!(test.app.tools().plugins.opened.is_none(), "the details panel closes and keeps its cached facts");
    {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
        assert!(ui.find("Project (this workspace)").is_err(), "no scope is asked for until the install button is pressed");
    }
    drop(tools::update(&mut test.app, Msg::PluginsScope(install.clone())));
    assert!(test.app.tools().plugins.action.preview.is_none(), "the scope choice previews nothing yet");
    {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
        assert!(ui.find("Project (this workspace)").is_ok(), "project scope is offered");
        assert!(ui.find("User (every project)").is_ok(), "user scope is offered");
    }
    drop(tools::update(&mut test.app, Msg::PluginsScopeSubmit));
    let preview = test.app.tools().plugins.action.preview.as_ref().expect("the chosen scope is previewed");
    assert_eq!(preview.action().scope.as_deref(), Some("project"), "project is the default choice");
    assert_eq!(preview.action().target, "review@team");
    {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
        assert!(ui.find("Adds a hook that runs on every prompt.").is_ok(), "the bundle's warnings are disclosed before install");
        assert!(ui.find("Components unknown until installed.").is_ok(), "uninspected components say so");
    }
    drop(tools::update(&mut test.app, Msg::PluginsCancel));
    assert!(test.app.tools().plugins.action.preview.is_none(), "cancel drops the preview");
    drop(tools::update(&mut test.app, Msg::PluginsScope(install)));
    drop(tools::update(&mut test.app, Msg::PluginsScopePick(tools::plugins::Scope::User)));
    drop(tools::update(&mut test.app, Msg::PluginsScopeSubmit));
    assert_eq!(test.app.tools().plugins.action.preview.as_ref().map(|preview| preview.action().scope.clone()), Some(Some("user".into())), "the picked scope is used");
    drop(tools::update(&mut test.app, Msg::PluginsCancel));
    let plugins = &test.app.tools().plugins;
    assert!(plugins.pending.is_none() && plugins.action.preview.is_none() && plugins.action.running.is_none() && plugins.action.outcome.is_none(), "cancel leaves no state");
}

#[test]
fn details_capabilities_plan_the_rows_scope_and_npm_rows_keep_the_handoff() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    let installed = Plugin { id: "review@team".into(), name: "review".into(), catalog: Some("team".into()), scope: Some("user".into()), installed: Installed::Yes { enabled: Some(true) }, ..Plugin::default() };
    let npm = Plugin { id: "npm-thing".into(), name: "npm-thing".into(), ..Plugin::default() };
    drop(tools::plugins::listed(&mut test.app, "omp", 1, Listing { rows: vec![installed.clone(), npm.clone()], ..Listing::default() }));
    let open = |test: &mut TestApp, plugin: &Plugin| {
        drop(tools::update(&mut test.app, Msg::PluginsDetails("omp", plugin.id.clone(), plugin.scope.clone())));
        let key = test.app.tools().plugins.opened.clone().expect("the details panel opens");
        let stamp = test.app.tools().plugins.detail_stamp(&key).expect("the details read is pending");
        tools::plugins::details_loaded(&mut test.app, key, stamp, Details { components: Ok(Vec::new()), ..Details::default() });
    };
    open(&mut test, &npm);
    {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
        assert!(ui.find("Run `omp plugin install npm-thing` in a terminal, then Refresh.").is_ok(), "a row without a marketplace catalog keeps its handoff text");
    }
    open(&mut test, &installed);
    {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
        assert!(ui.find("Remove").is_ok(), "an installed marketplace plugin can be removed");
    }
    let remove = tools::plugins::action_for("omp", &installed, ActionKind::Remove);
    let expected = Action { harness: "omp".into(), kind: ActionKind::Remove, target: "review@team".into(), scope: Some("user".into()) };
    assert_eq!(remove, expected, "the preview reuses the row's scope");
    drop(tools::update(&mut test.app, Msg::PluginsPreview(remove)));
    let preview = test.app.tools().plugins.action.preview.as_ref().expect("the remove preview is planned");
    assert_eq!(preview.action().scope.as_deref(), Some("user"));
}

#[test]
fn a_verified_native_install_reloads_state_and_shows_the_reload() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    let plugin = Plugin { id: "review@team".into(), name: "review".into(), catalog: Some("team".into()), ..Plugin::default() };
    drop(tools::plugins::listed(&mut test.app, "omp", 1, Listing::default()));
    drop(tools::plugins::load(&mut test.app, "omp"));
    let cwd = test.app.tools().plugins.cwd.clone();
    let stamp = fetch(&test, "omp", &cwd).expect("the catalog fetch runs");
    tools::plugins::catalogs(&mut test.app, "omp", stamp, cwd.clone(), Listing { rows: vec![plugin.clone()], ..Listing::default() });
    drop(tools::update(&mut test.app, Msg::PluginsDetails("omp", plugin.id.clone(), plugin.scope.clone())));
    let key = test.app.tools().plugins.opened.clone().expect("the details panel opens");
    let stamp = test.app.tools().plugins.detail_stamp(&key).expect("the details read is pending");
    tools::plugins::details_loaded(&mut test.app, key, stamp, Details { components: Ok(Vec::new()), ..Details::default() });
    let action = Action { harness: "omp".into(), kind: ActionKind::Install, target: plugin.id.clone(), scope: Some("project".into()) };
    assert!(test.app.tools().plugins.details_of(&action).is_some(), "the preview can list the cached details");
    drop(tools::update(&mut test.app, Msg::PluginsPreview(action.clone())));
    let id = test.app.tools().plugins.action.id;
    drop(tools::update(&mut test.app, Msg::PluginsConfirm(id)));
    drop(tools::update(&mut test.app, Msg::PluginsRan(id, Outcome {
        action, ok: true, summary: "Installed review@team at project scope (1.0.1).".into(), code: Some(0), stdout: String::new(), stderr: String::new(),
        reload: Some("Run /reload-plugins in open omp sessions.".into()),
    })));
    assert_eq!(generations(&test), [2; 4], "every installed listing reloads");
    assert!(fetch(&test, "omp", &cwd).is_some(), "omp's catalogs reload for the live workspace");
    assert!(test.app.tools().plugins.catalogs("omp", &cwd).is_none(), "the stale catalog cache is dropped");
    assert!(test.app.tools().plugins.details_of(&Action { harness: "omp".into(), kind: ActionKind::Install, target: "review@team".into(), scope: Some("project".into()) }).is_none(), "the acted plugin's details are read again next open");
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
    assert!(ui.find("Installed review@team at project scope (1.0.1).").is_ok());
    assert!(ui.find("✓").is_ok());
    assert!(ui.find("Run /reload-plugins in open omp sessions.").is_ok(), "the reload shows on success");
}

#[test]
fn an_unverified_native_remove_renders_as_failure() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    let action = Action { harness: "omp".into(), kind: ActionKind::Remove, target: "review@team".into(), scope: Some("project".into()) };
    drop(tools::update(&mut test.app, Msg::PluginsPreview(action.clone())));
    let id = test.app.tools().plugins.action.id;
    drop(tools::update(&mut test.app, Msg::PluginsConfirm(id)));
    drop(tools::update(&mut test.app, Msg::PluginsRan(id, Outcome {
        action, ok: false, summary: "omp reported success but review@team is still installed at project scope.".into(), code: Some(0),
        stdout: "✘ review@team is not installed".into(), stderr: String::new(), reload: Some("Running omp sessions keep the plugin until they restart.".into()),
    })));
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
    assert!(ui.find("✗").is_ok(), "an unverified action is marked as a failure");
    assert!(ui.find("omp reported success but review@team is still installed at project scope.").is_ok());
    assert!(ui.find("Running omp sessions keep the plugin until they restart.").is_err(), "a failure does not suggest a reload");
    assert!(ui.find("✓").is_err(), "a failure never renders as success");
}

#[test]
fn a_claude_install_asks_for_scope_notes_the_committed_settings_and_previews_the_project_write() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    let plugin = Plugin { id: "review@team".into(), name: "review".into(), catalog: Some("team".into()), ..Plugin::default() };
    let install = tools::plugins::action_for("claude", &plugin, ActionKind::Install);
    assert_eq!(install.harness, "claude");
    assert!(install.scope.is_none(), "the claude install leaves the scope to the chooser");
    drop(tools::update(&mut test.app, Msg::PluginsScope(install)));
    {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
        assert!(ui.find("Project (this workspace)").is_ok(), "project scope is offered");
        assert!(ui.find("User (every project)").is_ok(), "user scope is offered");
        assert!(ui.find("Claude Code records project plugins in .claude/settings.json, which is usually committed.").is_ok(), "the project choice explains the committed settings file");
    }
    drop(tools::update(&mut test.app, Msg::PluginsScopePick(tools::plugins::Scope::User)));
    {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
        assert!(ui.find("Claude Code records project plugins in .claude/settings.json, which is usually committed.").is_err(), "a user install writes nothing to the workspace");
    }
    drop(tools::update(&mut test.app, Msg::PluginsScopePick(tools::plugins::Scope::Project)));
    drop(tools::update(&mut test.app, Msg::PluginsScopeSubmit));
    let preview = test.app.tools().plugins.action.preview.as_ref().expect("the claude install previews");
    assert_eq!(preview.action().harness, "claude");
    assert_eq!(preview.action().scope.as_deref(), Some("project"));
    let effect = preview.effects().iter()
        .find(|effect| effect.ends_with(", which is usually committed and shared with your team.") && effect.contains(".claude") && effect.contains("settings.json"))
        .unwrap_or_else(|| panic!("the project preview names the settings file, got {:?}", preview.effects()));
    assert!(effect.starts_with("Writes enabledPlugins to ") && effect.contains(&test.app.tools().plugins.cwd.display().to_string()), "the effect names the workspace's settings file: {effect}");
    let effect = effect.clone();
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
    assert!(ui.find(effect.as_str()).is_ok(), "the preview card shows the settings effect line");
}

#[test]
fn a_claude_remove_preview_reuses_the_rows_scope_including_local() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    let project = Plugin { id: "review@team".into(), name: "review".into(), catalog: Some("team".into()), scope: Some("project".into()), installed: Installed::Yes { enabled: Some(true) }, ..Plugin::default() };
    drop(tools::plugins::listed(&mut test.app, "claude", 1, Listing { rows: vec![project.clone()], ..Listing::default() }));
    let remove = tools::plugins::action_for("claude", &project, ActionKind::Remove);
    assert_eq!(remove.scope.as_deref(), Some("project"), "the remove reuses the row's scope");
    drop(tools::update(&mut test.app, Msg::PluginsPreview(remove)));
    let preview = test.app.tools().plugins.action.preview.as_ref().expect("the claude remove previews");
    assert_eq!(preview.action().scope.as_deref(), Some("project"));
    assert!(preview.command().contains("uninstall"), "the preview runs claude's uninstall");
    assert!(preview.command().contains("review@team"));
    drop(tools::update(&mut test.app, Msg::PluginsCancel));

    let local = Plugin { id: "review@team".into(), name: "review".into(), catalog: Some("team".into()), scope: Some("local".into()), installed: Installed::Yes { enabled: Some(true) }, ..Plugin::default() };
    drop(tools::plugins::listed(&mut test.app, "claude", 2, Listing { rows: vec![local.clone()], ..Listing::default() }));
    let remove = tools::plugins::action_for("claude", &local, ActionKind::Remove);
    assert_eq!(remove.scope.as_deref(), Some("local"), "a local row keeps its local scope");
    drop(tools::update(&mut test.app, Msg::PluginsPreview(remove)));
    let preview = test.app.tools().plugins.action.preview.as_ref().expect("the local remove previews");
    assert_eq!(preview.action().scope.as_deref(), Some("local"));
}

#[test]
fn an_ok_claude_outcome_reloads_installed_and_claude_catalogs() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    let plugin = Plugin { id: "review@team".into(), name: "review".into(), catalog: Some("team".into()), ..Plugin::default() };
    drop(tools::plugins::listed(&mut test.app, "claude", 1, Listing::default()));
    drop(tools::plugins::load(&mut test.app, "claude"));
    let cwd = test.app.tools().plugins.cwd.clone();
    let stamp = fetch(&test, "claude", &cwd).expect("the claude catalog fetch runs");
    tools::plugins::catalogs(&mut test.app, "claude", stamp, cwd.clone(), Listing { rows: vec![plugin.clone()], ..Listing::default() });
    drop(tools::update(&mut test.app, Msg::PluginsScope(tools::plugins::action_for("claude", &plugin, ActionKind::Install))));
    drop(tools::update(&mut test.app, Msg::PluginsScopeSubmit));
    let id = test.app.tools().plugins.action.id;
    drop(tools::update(&mut test.app, Msg::PluginsConfirm(id)));
    let action = Action { harness: "claude".into(), kind: ActionKind::Install, target: plugin.id.clone(), scope: Some("project".into()) };
    drop(tools::update(&mut test.app, Msg::PluginsRan(id, Outcome {
        action, ok: true, summary: "Claude Code installed review@team at project scope.".into(), code: Some(0),
        stdout: String::new(), stderr: String::new(), reload: Some("Restart Claude Code sessions to load the change.".into()),
    })));
    assert_eq!(generations(&test), [2; 4], "every installed listing reloads");
    assert!(fetch(&test, "claude", &cwd).is_some(), "claude's catalogs reload for the live workspace");
    assert!(test.app.tools().plugins.catalogs("claude", &cwd).is_none(), "the stale claude catalog cache is dropped");
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
    assert!(ui.find("✓").is_ok());
    assert!(ui.find("Claude Code installed review@team at project scope.").is_ok());
    assert!(ui.find("Restart Claude Code sessions to load the change.").is_ok(), "the claude reload shows on success");
}

#[test]
fn a_codex_install_skips_the_scope_choice_and_previews_the_user_wide_command() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    let plugin = Plugin { id: "review@team".into(), name: "review".into(), catalog: Some("team".into()), ..Plugin::default() };
    drop(tools::plugins::listed(&mut test.app, "codex", 1, Listing { rows: vec![plugin.clone()], ..Listing::default() }));
    let install = tools::plugins::action_for("codex", &plugin, ActionKind::Install);
    assert_eq!(install, Action { harness: "codex".into(), kind: ActionKind::Install, target: "review@team".into(), scope: Some("user".into()) }, "a codex install is user-wide and never asks for a scope");
    drop(tools::update(&mut test.app, Msg::PluginsPreview(install)));
    assert!(test.app.tools().plugins.pending.is_none(), "no scope choice is opened");
    let preview = test.app.tools().plugins.action.preview.as_ref().expect("the real preview plans the codex install");
    assert_eq!(preview.action().harness, "codex");
    assert_eq!(preview.action().scope.as_deref(), Some("user"));
    assert_eq!(preview.cwd(), test.app.tools().plugins.cwd.as_path(), "the preview runs in the workspace");
    let program = test.app.services.harnesses.program("codex");
    assert!(preview.command().to_lowercase().contains(&program.display().to_string().to_lowercase()), "codex runs its own program, got {}", preview.command());
    assert!(preview.command().ends_with("plugin add review@team --json"), "got {}", preview.command());
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
    assert!(ui.find("User (every project)").is_err(), "the scope chooser never opens");
    assert!(ui.find("Confirm").is_ok(), "the preview card asks to confirm");
}

#[test]
fn a_codex_installed_row_offers_remove_and_explains_the_missing_commands() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    let plugin = Plugin { id: "review@team".into(), name: "review".into(), catalog: Some("team".into()), installed: Installed::Yes { enabled: Some(true) }, ..Plugin::default() };
    drop(tools::plugins::listed(&mut test.app, "codex", 1, Listing { rows: vec![plugin.clone()], ..Listing::default() }));
    drop(tools::update(&mut test.app, Msg::PluginsDetails("codex", plugin.id.clone(), plugin.scope.clone())));
    let key = test.app.tools().plugins.opened.clone().expect("the details panel opens");
    let stamp = test.app.tools().plugins.detail_stamp(&key).expect("the details read is pending");
    tools::plugins::details_loaded(&mut test.app, key, stamp, Details { components: Ok(Vec::new()), ..Details::default() });
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
    let mut unavailable = Vec::new();
    for capability in omgui_harness::plugins::capabilities("codex", Some(&plugin)) {
        match capability {
            omgui_harness::plugins::Capability::Native(ActionKind::Remove) => assert!(ui.find("Remove").is_ok(), "an installed codex plugin can be removed"),
            omgui_harness::plugins::Capability::Unavailable(kind, reason) => {
                assert!(ui.find(format!("{} unavailable: {reason}", kind.label()).as_str()).is_ok(), "the {kind:?} reason shows");
                unavailable.push(kind);
            }
            other => panic!("an installed codex row offers only Remove, got {other:?}"),
        }
    }
    assert!(unavailable.contains(&ActionKind::Update) && unavailable.contains(&ActionKind::Disable), "codex's missing update and on/off commands are explained, got {unavailable:?}");
    drop(ui);
    let remove = tools::plugins::action_for("codex", &plugin, ActionKind::Remove);
    assert_eq!(remove.scope.as_deref(), Some("user"), "the remove is user-wide too");
    drop(tools::update(&mut test.app, Msg::PluginsPreview(remove)));
    let preview = test.app.tools().plugins.action.preview.as_ref().expect("the codex remove previews");
    assert!(preview.command().ends_with("plugin remove review@team --json"), "got {}", preview.command());
}

#[test]
fn an_ok_codex_outcome_starts_no_catalog_download_this_workspace_never_loaded() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    let plugin = Plugin { id: "review@team".into(), name: "review".into(), catalog: Some("team".into()), ..Plugin::default() };
    drop(tools::plugins::listed(&mut test.app, "codex", 1, Listing { rows: vec![plugin.clone()], ..Listing::default() }));
    let cwd = test.app.tools().plugins.cwd.clone();
    let action = Action { harness: "codex".into(), kind: ActionKind::Install, target: plugin.id.clone(), scope: Some("user".into()) };
    drop(tools::update(&mut test.app, Msg::PluginsPreview(action.clone())));
    let id = test.app.tools().plugins.action.id;
    drop(tools::update(&mut test.app, Msg::PluginsConfirm(id)));
    drop(tools::update(&mut test.app, Msg::PluginsRan(id, Outcome {
        action, ok: true, summary: "Installed review@team for Codex (1.0.1).".into(), code: Some(0), stdout: String::new(), stderr: String::new(),
        reload: Some("Start a new Codex session to load the change.".into()),
    })));
    assert_eq!(generations(&test), [2; 4], "every installed listing reloads");
    assert!(fetch(&test, "codex", &cwd).is_none(), "a codex run never starts the remote catalog download");
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), page::view(&test.app));
    assert!(ui.find("✓").is_ok());
    assert!(ui.find("Start a new Codex session to load the change.").is_ok(), "the codex reload shows on success");
}

#[test]
fn an_ok_codex_outcome_reloads_the_catalogs_this_workspace_had_loaded() {
    let mut test = crate::app::tests::TestApp::test("fake");
    section(&mut test);
    let plugin = Plugin { id: "review@team".into(), name: "review".into(), catalog: Some("team".into()), ..Plugin::default() };
    drop(tools::plugins::listed(&mut test.app, "codex", 1, Listing::default()));
    drop(tools::plugins::load(&mut test.app, "codex"));
    let cwd = test.app.tools().plugins.cwd.clone();
    let stamp = fetch(&test, "codex", &cwd).expect("the codex catalog fetch runs");
    tools::plugins::catalogs(&mut test.app, "codex", stamp, cwd.clone(), Listing { rows: vec![plugin.clone()], ..Listing::default() });
    let action = Action { harness: "codex".into(), kind: ActionKind::Install, target: plugin.id.clone(), scope: Some("user".into()) };
    drop(tools::update(&mut test.app, Msg::PluginsPreview(action.clone())));
    let id = test.app.tools().plugins.action.id;
    drop(tools::update(&mut test.app, Msg::PluginsConfirm(id)));
    drop(tools::update(&mut test.app, Msg::PluginsRan(id, Outcome {
        action, ok: true, summary: "Installed review@team for Codex (1.0.1).".into(), code: Some(0), stdout: String::new(), stderr: String::new(), reload: None,
    })));
    assert!(fetch(&test, "codex", &cwd).is_some(), "a loaded codex catalog is read again for the live workspace");
    assert!(test.app.tools().plugins.catalogs("codex", &cwd).is_none(), "the stale codex catalog cache is dropped");
}
