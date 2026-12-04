//! Full-app tests of the tools feature (`omgui_ui_tools`).

use omgui_ui_tools::tools::StateAccess as _;
use omgui_ui_tools::tools::{self, Msg, Section, page};
use omgui_harness::plugins::{Inventory, Listing, Plugin};

use crate::app::tests::TestApp;

fn slot<'a>(test: &'a TestApp, id: &str) -> &'a tools::plugins::Slot { test.app.tools().plugins.slot(id).expect("a listed harness") }
fn generations(test: &TestApp) -> [u64; 3] { tools::plugins::HARNESSES.map(|id| slot(test, id).generation) }
fn inventory(installed: &[&str], notices: &[&str]) -> Inventory {
    Inventory {
        installed: Listing {
            rows: installed.iter().map(|id| Plugin { id: (*id).into(), name: (*id).into(), catalog: None, version: None, scope: None }).collect(),
            notices: notices.iter().map(|notice| (*notice).into()).collect(),
        },
        available: Listing::default(),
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
        assert!(slot(&test, id).loading && slot(&test, id).inventory.is_none(), "{id} is invalidated before the read");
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
    tools::plugins::listed(&mut test.app, "codex", stale[0], inventory(&["old"], &[]));
    tools::plugins::listed(&mut test.app, "claude", stale[1], inventory(&[], &["old error"]));
    assert!(slot(&test, "codex").inventory.is_none() && slot(&test, "codex").loading, "a stale success is dropped");
    assert!(slot(&test, "claude").inventory.is_none() && slot(&test, "claude").loading, "a stale failure is dropped");
    tools::plugins::listed(&mut test.app, "codex", 2, inventory(&["new"], &[]));
    assert_eq!(slot(&test, "codex").inventory.as_ref().expect("the current inventory").installed.rows[0].id, "new");
    assert!(!slot(&test, "codex").loading);
    tools::plugins::listed(&mut test.app, "claude", 2, inventory(&[], &["unsupported version"]));
    let claude = slot(&test, "claude").inventory.as_ref().expect("the current inventory");
    assert_eq!(claude.installed.notices, ["unsupported version"]);
    assert!(claude.installed.rows.is_empty());
    assert!(slot(&test, "codex").inventory.is_some() && slot(&test, "omp").loading, "one harness's failure keeps the others");
    let roots = [test.dir.path().join("a"), test.dir.path().join("b")];
    test.app.shell.workspace.cwd = roots[1].clone();
    drop(tools::plugins::refresh(&mut test.app));
    let b = generations(&test);
    test.app.shell.workspace.cwd = roots[0].clone();
    drop(tools::plugins::refresh(&mut test.app));
    tools::plugins::listed(&mut test.app, "codex", b[0], inventory(&["b"], &[]));
    assert!(slot(&test, "codex").inventory.is_none(), "A → B → A drops B's result");
    let current = generations(&test)[0];
    tools::plugins::listed(&mut test.app, "codex", current, inventory(&["a"], &[]));
    assert_eq!(slot(&test, "codex").inventory.as_ref().expect("the newest inventory").installed.rows[0].id, "a");
    assert_eq!(test.app.tools().plugins.cwd, roots[0]);
}

#[test]
fn plugin_view_keeps_installed_empty_and_available_partial_states_distinct() {
    let mut test = crate::app::tests::TestApp::test("fake");
    drop(tools::update(&mut test.app, Msg::Section(Section::Plugins)));
    let plugin = |version: &str, scope| Plugin {
        id: "review@team".into(), name: "review".into(), catalog: Some("team".into()),
        version: Some(version.into()), scope,
    };
    let mut omp = inventory(&[], &[]);
    omp.installed.rows.push(plugin("1", Some("user".into())));
    let mut claude = Inventory::default();
    claude.available.rows.push(plugin("2", None));
    claude.available.notices.push("Another catalog could not be read.".into());
    tools::plugins::listed(&mut test.app, "omp", 1, omp);
    tools::plugins::listed(&mut test.app, "claude", 1, claude);
    let view = page::view(&test.app);
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), view);
    for text in ["catalog team · version 1 · scope user", "catalog team · version 2", "No plugins installed", "Another catalog could not be read."] {
        assert!(ui.find(text).is_ok(), "missing {text}");
    }
}
