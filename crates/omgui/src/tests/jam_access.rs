use std::sync::Arc;

use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::Capabilities;
use omgui_core::{Draft, PatchSink, attr};
use omgui_jam::run::{NodeState, Run};
use omgui_ui_core::app::{App, Message};
use omgui_ui_session::{harness, hooks, sessions::StateAccess as _};
use omgui_app::delegation::{delegations, git};

use crate::app::tests::TestApp;

fn lead(test: &mut TestApp, approval: Option<&str>, board: &str) -> String {
    if let Some(mode) = approval {
        test.send(Message::from(harness::Msg::Access(mode.into())));
    }
    let root = test.session("Lead the project");
    test.harness = test.harness.clone().capabilities(Capabilities::builder().host_tools().build())
        .with_delegation_access(&AccessLevel::ALL)
        .with_question();
    let executable = test.dir.path().join("no-omp");
    test.app.services.harnesses.add_adapter(Arc::new(test.harness.clone()), "omp", true, None, Some(executable));
    test.app.services.boards.create(&root, "lead", board).unwrap();
    root
}

fn apply(test: &mut TestApp, root: &str, source: &str) {
    // Application launch failures reach the shell through its event subscription.
    test.pump_feeds();
    let task = {
        let _entered = test.runtime.enter();
        (hooks::jam(&test.app).graph_apply)(&mut test.app, root, None, source, false, None).unwrap()
    };
    test.run(task);
}

fn record(app: &App, root: &str) -> Run {
    let board = app.services.boards.load(root).unwrap();
    Run::from_record(&board.runs.last().unwrap().record).unwrap()
}

fn child(test: &mut TestApp, root: &str, name: &str) -> String {
    test.until("node opens a worker session", |app| {
        record(app, root).nodes.iter().find(|node| node.path == name).and_then(|node| node.session.as_deref())
            .is_some_and(|id| app.sessions().get(id).is_some_and(|session| session.live_harness().is_some()))
    });
    record(&test.app, root).nodes.into_iter().find(|node| node.path == name).unwrap().session.unwrap()
}

fn assert_denied(test: &mut TestApp, root: &str) {
    test.until("the jam worker is assigned or denied", |app| {
        let run = record(app, root);
        run.nodes[0].session.is_some() || run.nodes[0].state == NodeState::Failed
    });
    let run = record(&test.app, root);
    assert_eq!(run.nodes[0].state, NodeState::Failed);
    assert!(run.nodes[0].session.is_none());
    assert!(test.app.services.boards.load(root).unwrap().by_label("worker").is_none());
    let lead = test.app.services.library.load(root).unwrap();
    assert!(delegations(&lead).all(|job| job.str_attr(attr::TITLE) != Some("worker")));
    test.until("the shell reports access_escalation_denied", |app| {
        app.shell.notice.as_deref().is_some_and(|notice| notice.contains("access_escalation_denied"))
    });
}

const FULL: &str = "[[node]]\nid = 'worker'\nprompt = 'Run the check.'\noutcomes = ['ok']\naccess = 'full'\n";

#[test]
fn explicit_access_reaches_the_worker_adapter_but_omission_stays_read_only() {
    let mut test = TestApp::test("omp");
    let root = lead(&mut test, Some("yolo"), "full");
    apply(&mut test, &root, &(FULL.to_owned() + "\n[[node]]\nid = 'observer'\nprompt = 'Observe.'\noutcomes = ['ok']\n"));
    let worker = child(&mut test, &root, "worker");
    let observer = child(&mut test, &root, "observer");
    let seen = test.harness.seen();
    let access = |id: &str| seen.configs.iter().find(|config| config.session_id == id).unwrap().delegated_access;
    assert_eq!(seen.configs.iter().find(|config| config.session_id == root).unwrap().approval_mode.as_deref(), Some("yolo"));
    assert_eq!(access(&worker), Some(AccessLevel::Full));
    assert_eq!(access(&observer), Some(AccessLevel::ReadOnly));
}

#[test]
fn board_and_lead_both_cap_access_before_enrollment_or_launch() {
    for (approval, board, requested, restriction) in [
        (Some("yolo"), "ask", "edits", None),
        (Some("yolo"), "tools", "full", None),
        (Some("write"), "full", "full", None),
        (None, "full", "full", None),
        (Some("yolo"), "full", "ask", Some((attr::MODE, "plan"))),
        (Some("yolo"), "full", "ask", Some((attr::DELEGATED_ACCESS, "read-only"))),
    ] {
        let mut test = TestApp::test("omp");
        let root = lead(&mut test, approval, board);
        if let Some((name, value)) = restriction {
            let writer = test.app.sessions().get(&root).unwrap().writer.as_ref().unwrap();
            let node = writer.with_dom(|dom| dom.root().unwrap().id);
            writer.commit(Draft::set(node, name, value)).unwrap();
        }
        apply(&mut test, &root, &FULL.replace("access = 'full'", &format!("access = '{requested}'")));
        assert_denied(&mut test, &root);
        assert!(test.harness.seen().configs.iter().all(|config| config.session_id == root));
    }
}

#[test]
fn configured_upgrade_does_not_elevate_the_live_lead() {
    let mut test = TestApp::test("omp");
    let root = lead(&mut test, None, "full");
    test.app.services.config.edit(|config| config.harness.approval_modes.insert("omp".into(),
        omgui_settings::app::ApprovalPreference { mode: "yolo".into(), selection: "new-selection".into() })).unwrap();
    crate::app::sync_config(&mut test.app);
    apply(&mut test, &root, FULL);
    assert_denied(&mut test, &root);
}

#[test]
fn ask_board_launches_worker_with_explicit_ask_policy() {
    let mut test = TestApp::test("omp");
    let root = lead(&mut test, Some("yolo"), "ask");
    apply(&mut test, &root, &FULL.replace("access = 'full'", "access = 'ask'"));
    let worker = child(&mut test, &root, "worker");
    let seen = test.harness.seen();
    let config = seen.configs.iter().find(|config| config.session_id == worker).unwrap();
    // The native OMP fixture exercises the prompt policy itself; ScriptedAdapter only records the launch.
    assert_eq!(config.delegated_access, Some(AccessLevel::Ask));
    assert!(config.approval_mode.is_none());
}

#[test]
fn disk_only_restart_rechecks_board_and_configured_lead_authority() {
    for (board, remove_preference) in [("full", false), ("tools", false), ("full", true)] {
        let mut test = TestApp::test("omp");
        let root = lead(&mut test, Some("yolo"), "full");
        apply(&mut test, &root, FULL);
        let old = child(&mut test, &root, "worker");
        test.app.services.boards.set_permissions(&root, board).unwrap();
        if remove_preference {
            test.app.services.config.edit(|config| config.harness.approval_modes.remove("omp")).unwrap();
        }
        let mut test = test.reopen_booted();
        if board == "full" && !remove_preference {
            test.until("a new worker is assigned", |app| {
                record(app, &root).nodes[0].session.as_deref().is_some_and(|id| id != old)
            });
            let new = child(&mut test, &root, "worker");
            let seen = test.harness.seen();
            assert_eq!(seen.configs.iter().find(|config| config.session_id == new).unwrap().delegated_access, Some(AccessLevel::Full));
        } else {
            test.until("restart is denied by current authority", |app| record(app, &root).nodes[0].state == NodeState::Failed);
            assert!(record(&test.app, &root).nodes[0].session.is_none());
            let board = test.app.services.boards.load(&root).unwrap();
            assert!(board.members.iter().all(|member| member.id == old || member.id == root || member.id == omgui_jam::board::USER));
            let lead = test.app.services.library.load(&root).unwrap();
            assert!(delegations(&lead).all(|job| job.str_attr(attr::SESSION) == Some(old.as_str())));
            assert!(!test.harness.seen().configs.iter().any(|config| config.session_id != root && config.session_id != old));
        }
    }
}

#[test]
fn writable_worktree_launch_preserves_the_lead_checkout() {
    let mut test = TestApp::test("omp");
    let repo = test.dir.path().join("repo");
    let subdir = repo.join("nested");
    std::fs::create_dir_all(&subdir).unwrap();
    git(&repo, &["init", "--template="], None).unwrap();
    std::fs::write(subdir.join("example"), "committed").unwrap();
    git(&repo, &["add", "--", "nested/example"], None).unwrap();
    git(&repo, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "core.hooksPath=", "commit", "--no-gpg-sign", "-m", "initial"], None).unwrap();
    std::fs::write(subdir.join("example"), "lead's changes").unwrap();
    test.app.shell.workspace.cwd = subdir.clone();
    test.app.shell.workspace.project = Some("worktree-policy".into());
    test.app.services.config.edit(|config| config.projects.entry("worktree-policy".into())
        .or_default().disabled_tools.insert("web_search".into())).unwrap();
    let root = lead(&mut test, Some("yolo"), "tools");
    apply(&mut test, &root, &(FULL.replace("access = 'full'", "access = 'edits'") + "isolation = 'worktree'\n"));
    let worker = child(&mut test, &root, "worker");
    let seen = test.harness.seen();
    let config = seen.configs.iter().find(|config| config.session_id == worker).unwrap();
    let checkout = test.app.services.dirs.data.join("delegations").join(&worker).canonicalize().unwrap();
    assert_eq!(config.delegated_access, Some(AccessLevel::Edits));
    assert_eq!(config.cwd, checkout.join("nested"));
    assert_eq!(config.delegation_source_cwd.as_deref(), Some(subdir.as_path()));
    assert!(config.disabled_tools.iter().any(|tool| tool == "web_search"));
    let lead = seen.configs.iter().find(|config| config.session_id == root).unwrap();
    assert!(lead.disabled_tools.iter().any(|tool| tool == "web_search"));
    assert_eq!(std::fs::read_to_string(config.cwd.join("example")).unwrap(), "committed");
    // Exercise Git in the worker's actual launch directory; a staged change must not
    // touch either the lead's working file or its index.
    std::fs::write(config.cwd.join("example"), "worker change").unwrap();
    git(&config.cwd, &["add", "--", "example"], None).unwrap();
    assert_eq!(git(&config.cwd, &["show", ":nested/example"], None).unwrap(), "worker change");
    assert_eq!(git(&subdir, &["show", ":nested/example"], None).unwrap(), "committed");
    assert_eq!(std::fs::read_to_string(subdir.join("example")).unwrap(), "lead's changes");
    assert_eq!(test.app.sessions().get(&root).unwrap().cwd().unwrap(), subdir);

    // Build the same launch config the lifecycle uses to resume, from the persisted worker.
    // The lead is not open, so resolving its source cwd must use the stored journal.
    let test = test.reopen();
    assert!(test.app.sessions().get(&root).is_none());
    let journal = test.app.services.library.load(&worker).unwrap();
    let worker_id = omgui_bus::SessionId::from(worker.as_str());
    let adapter = test.app.services.harnesses.adapter("omp").unwrap();
    let target = omgui_ui_session::sessions::Target {
        session: &worker_id, harness: "omp", capabilities: adapter.capabilities(), resume: true,
    };
    let resumed = omgui_ui_lifecycle::sessions::config(&test.app, &target, Some(&journal));
    assert_eq!(resumed.delegated_access, Some(AccessLevel::Edits));
    assert_eq!(resumed.cwd, checkout.join("nested"));
    assert_eq!(resumed.delegation_source_cwd.as_deref(), Some(subdir.as_path()));
    assert!(resumed.disabled_tools.iter().any(|tool| tool == "web_search"));
}

#[test]
fn agent_node_rejects_blank_rendered_cwd_before_starting_worker() {
    const WHITESPACE: &str = "   ";
    for (kind, checkout) in [("optional", None), ("required", Some("")), ("required", Some(WHITESPACE))] {
        let mut test = TestApp::test("omp");
        let repo = test.dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "--template="], None).unwrap();
        #[cfg(unix)]
        if checkout == Some(WHITESPACE) {
            std::fs::create_dir(repo.join(WHITESPACE)).unwrap();
        }
        test.app.shell.workspace.cwd = repo;
        let root = lead(&mut test, Some("yolo"), "tools");
        let source = format!(
            "args = {{ checkout = '{kind}' }}\n[[node]]\nid = 'worker'\nprompt = 'Fix it.'\noutcomes = ['ok']\naccess = 'edits'\ncwd = '{{{{args.checkout}}}}'\n"
        );
        let args = checkout.into_iter().map(|dir| ("checkout".into(), dir.into())).collect();
        let task = {
            let _entered = test.runtime.enter();
            (hooks::jam(&test.app).start_source)(&mut test.app, &root, &source, None, args, false, false).unwrap()
        };
        test.run(task);
        test.until("worker fails or starts", |app| {
            let run = record(app, &root);
            let node = &run.nodes[0];
            node.state == NodeState::Failed || node.session.as_deref()
                .is_some_and(|id| app.sessions().get(id).is_some_and(|session| session.live_harness().is_some()))
        });
        assert!(test.harness.seen().configs.iter().all(|config| config.session_id == root), "worker started for {checkout:?}");
        assert_eq!(record(&test.app, &root).nodes[0].state, NodeState::Failed, "{checkout:?}");
    }
}

#[test]
fn agent_node_cwd_starts_in_an_existing_checkout_of_the_lead_repository() {
    let mut test = TestApp::test("omp");
    let (repo, other) = (test.dir.path().join("repo"), test.dir.path().join("other"));
    for dir in [&repo, &other] {
        std::fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "--template="], None).unwrap();
    }
    std::fs::write(repo.join("example"), "committed").unwrap();
    git(&repo, &["add", "--", "example"], None).unwrap();
    git(&repo, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "core.hooksPath=", "commit", "--no-gpg-sign", "-m", "initial"], None).unwrap();
    let checkout = repo.join(".claude/worktrees/issue-7");
    git(&repo, &["worktree", "add", "-q", "-b", "issue-7", "--"], Some(&checkout)).unwrap();
    std::fs::create_dir(repo.join(".claude/worktrees/issue-8")).unwrap();
    test.app.shell.workspace.cwd = repo.clone();
    let root = lead(&mut test, Some("yolo"), "tools");
    let node = |id: &str, cwd: &str| format!("[[node]]\nid = '{id}'\nprompt = 'Fix it.'\noutcomes = ['ok']\naccess = 'edits'\ncwd = '{cwd}'\n\n");
    let rejected = [("stray", "../other"), ("stale", ".claude/worktrees/issue-8"), ("metadata", ".git")];
    let source = [("worker", ".claude/worktrees/issue-7"), ("local", ".")].into_iter()
        .chain(rejected).map(|(id, cwd)| node(id, cwd)).collect::<String>();
    apply(&mut test, &root, &source);
    let worker = child(&mut test, &root, "worker");
    let local = child(&mut test, &root, "local");
    let seen = test.harness.seen();
    let config = seen.configs.iter().find(|config| config.session_id == worker).unwrap();
    assert_eq!(config.cwd, omgui_util::fs::canonicalize(&checkout).unwrap());
    assert_eq!(config.delegation_source_cwd.as_deref(), Some(repo.as_path()));
    let config = seen.configs.iter().find(|config| config.session_id == local).unwrap();
    assert_eq!(config.cwd, omgui_util::fs::canonicalize(&repo).unwrap());
    assert_eq!(test.app.sessions().get(&root).unwrap().cwd().unwrap(), repo);
    test.until("rejected nodes fail or reach a live harness", |app| {
        let run = record(app, &root);
        rejected.iter().all(|(id, _)| {
            let node = run.nodes.iter().find(|node| node.path == *id).unwrap();
            node.state == NodeState::Failed || node.session.as_deref()
                .is_some_and(|id| app.sessions().get(id).is_some_and(|session| session.live_harness().is_some()))
        })
    });
    let run = record(&test.app, &root);
    for (id, cwd) in rejected {
        let node = run.nodes.iter().find(|node| node.path == id).unwrap();
        assert_eq!(node.state, NodeState::Failed, "{id} started in {cwd}");
    }
    assert!(test.harness.seen().configs.iter().all(|config| {
        [&root, &worker, &local].contains(&&config.session_id)
    }), "a rejected node reached the harness adapter");
}

#[test]
fn non_omp_lead_does_not_supply_native_read_provenance() {
    let mut test = TestApp::test("claude");
    let root = test.session("Lead the project");
    let omp = omgui_harness::testing::ScriptedAdapter::new("omp")
        .with_delegation_access(&[AccessLevel::ReadOnly]);
    let executable = test.dir.path().join("no-omp");
    test.app.services.harnesses.add_adapter(Arc::new(omp.clone()), "omp", true, None, Some(executable));
    test.app.services.boards.create(&root, "lead", "ask").unwrap();
    apply(&mut test, &root, &FULL.replace("access = 'full'", "access = 'read-only'"));
    let worker = child(&mut test, &root, "worker");
    let seen = omp.seen();
    let config = seen.configs.iter().find(|config| config.session_id == worker).unwrap();
    assert!(config.delegation_source_cwd.is_none());
}

#[test]
fn folder_jam_agents_come_from_its_agents_folder() {
    let mut test = TestApp::test("omp");
    let root = lead(&mut test, Some("yolo"), "tools");
    let folder = test.app.sessions().get(&root).unwrap().cwd().unwrap().join(".omp/jams/fix");
    std::fs::create_dir_all(folder.join("agents")).unwrap();
    std::fs::write(folder.join("fix.jam"), "[[node]]\nid = 'worker'\nagent = 'fixer'\nprompt = 'Fix the build.'\noutcomes = ['ok']\n").unwrap();
    std::fs::write(folder.join("agents/fixer.md"), "---\nname: fixer\n---\nBundled fixer instructions.\n").unwrap();
    let task = {
        let _entered = test.runtime.enter();
        (omgui_ui_session::hooks::jam(&test.app).start_config)(&mut test.app, &root, "fix", Default::default(), false).unwrap()
    };
    test.run(task);
    child(&mut test, &root, "worker");
    assert!(test.harness.seen().prompts.iter().any(|prompt| prompt.contains("Bundled fixer instructions.") && prompt.contains("Fix the build.")));
}
