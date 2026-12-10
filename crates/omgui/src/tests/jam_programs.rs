#![cfg(unix)]

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use iced::Task;
use omgui_contracts_base::tools::{CallCtx, ToolOutput};
use omgui_jam::run::{Control, NodeState, ResolvedInvocation, Run, RunStatus};
use omgui_jam::graph;
use omgui_ui_core::app::{App, Message};
use omgui_ui_session::{hooks, sessions::StateAccess as _};
use omgui_ui_tools::tools::StateAccess as _;
use serde_json::json;

use crate::app::tests::TestApp;

fn jam() -> (TestApp, String) {
    let mut test = TestApp::test("omp");
    let root = test.session("Set up deterministic checks");
    test.app.services.boards.create(&root, "lead", "ask").unwrap();
    (test, root)
}

fn record(app: &App, root: &str) -> Run {
    let board = app.services.boards.load(root).unwrap();
    Run::from_record(&board.runs.last().unwrap().record).unwrap()
}

fn apply(test: &mut TestApp, root: &str, source: &str) -> Task<Message> {
    let _entered = test.runtime.enter();
    (hooks::jam(&test.app).graph_apply)(&mut test.app, root, None, source, false, None).unwrap()
}

fn approve(test: &mut TestApp, root: &str, run: &str, path: &str, yes: bool) {
    let held = record(&test.app, root);
    let reviewed = held.nodes.iter().find(|node| node.path == path)
        .and_then(|node| node.pending.as_ref()).and_then(|pending| pending.reviewed_key());
    approve_reviewed(test, root, run, path, yes, reviewed);
}

fn approve_reviewed(test: &mut TestApp, root: &str, run: &str, path: &str, yes: bool, reviewed: Option<&str>) {
    let task = {
        let _entered = test.runtime.enter();
        (hooks::jam(&test.app).approve)(&mut test.app, root, run, path, yes, reviewed)
    };
    test.run(task);
}

fn single(command: &str) -> String { format!("[[node]]\nid = 'gate'\nrun = {command}\noutcomes = ['pass', 'fail']\n") }

fn lead_write(test: &mut TestApp, root: &str, source: &str, run: Option<&str>) -> ToolOutput {
    let spec = test.app.tools().interop.tools().into_iter()
        .find(|tool| tool.name == "jam_graph_write").unwrap();
    let caller = CallCtx { session_id: root.into(), ..Default::default() };
    let args = if let Some(run) = run { json!({ "toml": source, "run": run }) } else { json!({ "toml": source }) };
    let called = test.runtime.spawn((spec.run)(caller, args));
    test.until("the lead's graph is applied", |_| called.is_finished());
    test.runtime.block_on(called).unwrap().unwrap()
}

fn write_graph(test: &mut TestApp, root: &str, source: &str) {
    let result = lead_write(test, root, source, None);
    assert!(!result.is_error, "{}", result.joined_text());
}

#[test]
fn exit_and_last_stdout_json_choose_the_branch() {
    let (mut test, root) = jam();
    for (command, expected, summary) in [
        ("['true']", "pass", None),
        ("['sh', '-c', 'exit 1']", "fail", None),
        (r#"'''echo '{"outcome":"fail","summary":"from JSON","items":["one","two"]}'; echo; echo '{"outcome":"pass"}' >&2'''"#, "fail", Some("from JSON")),
    ] {
        let mut source = single(command);
        source.push_str(r#"
[[node]]
id = 'success'
run = ['true']
outcomes = ['good']
[[node]]
id = 'failure'
run = ['true']
outcomes = ['bad']
[[edge]]
from = 'gate'
on = 'pass'
to = 'success'
[[edge]]
from = 'gate'
on = 'fail'
to = 'failure'
"#);
        let task = apply(&mut test, &root, &source);
        test.run(task);
        let run = record(&test.app, &root);
        let (chosen, other, terminal) = if expected == "pass" { ("success", "failure", "good") } else { ("failure", "success", "bad") };
        assert_eq!(run.status, RunStatus::Finished { outcome: Some(terminal.into()) });
        let gate = run.nodes.iter().find(|node| node.path == "gate").unwrap();
        assert_eq!(gate.outcome.as_deref(), Some(expected));
        assert!(run.nodes.iter().any(|node| node.path == chosen && node.state == NodeState::Done));
        assert!(!run.nodes.iter().any(|node| node.path == other && node.state == NodeState::Done));
        if let Some(summary) = summary {
            assert_eq!(gate.summary.as_deref(), Some(summary));
            assert_eq!(gate.items, ["one", "two"]);
            let board = test.app.services.boards.load(&root).unwrap();
            let post = board.posts.iter().rev().find(|post| post.title == "gate: fail").unwrap();
            assert_eq!(post.channel, "#main");
            assert_eq!(post.content, summary);
            assert!(board.label(&post.author).starts_with("gate"));
            assert_ne!(post.author, root);
        }
    }
}

#[test]
fn agent_commands_are_held_until_approved_and_deny_never_runs() {
    let (mut test, root) = jam();
    let cwd = test.app.sessions().get(&root).unwrap().cwd().unwrap();
    let source = single(r#"'''printf '%s\n' "$JAM_RUN" "$JAM_NODE" > result'''"#);
    for yes in [false, true] {
        write_graph(&mut test, &root, &source);
        let held = record(&test.app, &root);
        assert_eq!(held.nodes[0].state, NodeState::Held);
        assert_eq!(held.nodes[0].pending.as_ref().unwrap().cwd, cwd.to_str().unwrap());
        assert!(!cwd.join("result").exists());
        approve(&mut test, &root, &held.id, "gate", yes);
        let ended = record(&test.app, &root);
        if yes {
            assert_eq!(ended.nodes[0].outcome.as_deref(), Some("pass"));
            assert_eq!(std::fs::read_to_string(cwd.join("result")).unwrap(), format!("{}\ngate\n", held.id));
        } else {
            assert_eq!(ended.nodes[0].outcome.as_deref(), Some("denied"));
            assert_eq!(ended.nodes[0].summary.as_deref(), Some("Denied by the user"));
            assert!(!cwd.join("result").exists());
        }
    }
    let approved = record(&test.app, &root).id;
    write_graph(&mut test, &root, &source);
    test.until("the exact approved command runs again", |app| {
        let run = record(app, &root);
        run.id != approved && run.status == (RunStatus::Finished { outcome: Some("pass".into()) })
    });
    let repeated = record(&test.app, &root);
    assert_eq!(std::fs::read_to_string(cwd.join("result")).unwrap(), format!("{}\ngate\n", repeated.id));
}

#[test]
fn tools_mode_holds_programs_and_full_access_releases_them_without_trusting_the_command() {
    let (mut test, root) = jam();
    let set_mode = |test: &mut TestApp, mode| {
        let task = {
            let _entered = test.runtime.enter();
            (hooks::jam(&test.app).permissions)(&mut test.app, &root, mode)
        };
        test.run(task);
    };
    set_mode(&mut test, "tools");
    write_graph(&mut test, &root, &single("'echo held'"));
    assert_eq!(record(&test.app, &root).nodes[0].state, NodeState::Held);
    set_mode(&mut test, "full");
    let resumed = record(&test.app, &root);
    assert_eq!(resumed.nodes[0].summary.as_deref(), Some("held"));
    assert_eq!(resumed.nodes[0].approval.as_deref(), Some("Approved by jam mode"));
    write_graph(&mut test, &root, &single("'echo immediate'"));
    test.until("the next program finishes without approval", |app| {
        record(app, &root).nodes[0].summary.as_deref() == Some("immediate")
    });
    let immediate = record(&test.app, &root);
    assert_eq!(immediate.nodes[0].approval.as_deref(), Some("Approved by jam mode"));
    assert!(test.app.services.boards.load(&root).unwrap().approved.is_empty());
    set_mode(&mut test, "ask");
    write_graph(&mut test, &root, &single("'echo held'"));
    assert_eq!(record(&test.app, &root).nodes[0].state, NodeState::Held);
}

#[test]
fn deny_fires_its_edge_without_running_the_rejected_command() {
    let (mut test, root) = jam();
    let source = single("['touch', 'rejected']") + r#"
[[node]]
id = 'fallback'
run = ['true']
outcomes = ['recovered']
[[edge]]
from = 'gate'
on = 'denied'
to = 'fallback'
"#;
    write_graph(&mut test, &root, &source);
    let live = record(&test.app, &root);
    approve(&mut test, &root, &live.id, "gate", false);
    let branched = record(&test.app, &root);
    assert_eq!(branched.nodes[0].outcome.as_deref(), Some("denied"));
    assert!(branched.nodes.iter().any(|node| node.path == "fallback" && node.state == NodeState::Held));
    approve(&mut test, &root, &live.id, "fallback", true);
    assert_eq!(record(&test.app, &root).status, RunStatus::Finished { outcome: Some("recovered".into()) });
    assert!(!test.app.sessions().get(&root).unwrap().cwd().unwrap().join("rejected").exists());
}

#[test]
fn applying_unrelated_graph_edits_does_not_approve_a_held_program() {
    let (mut test, root) = jam();
    let original = single("['touch', 'needs-review']");
    write_graph(&mut test, &root, &original);
    let held = record(&test.app, &root);
    let pending = held.nodes[0].pending.as_ref().unwrap();
    let held_key = pending.reviewed_key().unwrap();
    let draft = original + "\n[[node]]\nid = 'other'\nrun = ['true']\noutcomes = ['checked']\n";
    let task = {
        let _entered = test.runtime.enter();
        (hooks::jam(&test.app).graph_apply)(&mut test.app, &root, Some(&held.id), &draft, false, None).unwrap()
    };
    test.run(task);
    let applied = record(&test.app, &root);
    assert_eq!(applied.nodes[0].state, NodeState::Held);
    assert_eq!(applied.nodes.iter().find(|node| node.path == "other").unwrap().outcome.as_deref(), Some("checked"));
    assert!(!test.app.services.boards.load(&root).unwrap().approved.iter().any(|key| key == held_key));
    assert!(!test.app.sessions().get(&root).unwrap().cwd().unwrap().join("needs-review").exists());
}

#[test]
fn lead_cannot_start_another_live_run_but_user_can_replace_it() {
    let (mut test, root) = jam();
    let source = format!("name = 'Original check'\n{}", single("['true']"));
    write_graph(&mut test, &root, &source);
    let live = record(&test.app, &root);
    let next = single("['false']");
    let refused = lead_write(&mut test, &root, &next, None);
    assert!(refused.is_error, "{}", refused.joined_text());
    assert!(refused.joined_text().contains("Original check"));
    let next = graph::parse(Path::new("next.toml"), &next).unwrap();
    (hooks::jam(&test.app).save_config)(&test.app, &root, "next", &next, false).unwrap();
    let refused = omgui_ui_tools::tools::jam::runner::start_run(&mut test.app, &root, "next", Default::default()).err().unwrap();
    assert!(refused.contains("Original check"), "{refused}");
    assert!((hooks::jam(&test.app).start_config)(&mut test.app, &root, "missing", Default::default(), true).is_err());
    let board = test.app.services.boards.load(&root).unwrap();
    assert_eq!(board.runs.len(), 1);
    assert_eq!(board.live_run().unwrap().id, live.id);
    let amended = source + "\n[[node]]\nid = 'another'\nrun = ['false']\noutcomes = ['checked']\n";
    let revised = lead_write(&mut test, &root, &amended, Some(&live.id));
    assert!(!revised.is_error, "{}", revised.joined_text());
    let revised = record(&test.app, &root);
    assert_eq!(revised.id, live.id);
    assert_eq!(revised.nodes.iter().find(|node| node.path == "another").unwrap().added_by.as_deref(), Some("lead"));

    let task = {
        let _entered = test.runtime.enter();
        (hooks::jam(&test.app).start_config)(&mut test.app, &root, "next", Default::default(), true).unwrap()
    };
    test.run(task);
    let board = test.app.services.boards.load(&root).unwrap();
    assert_eq!(board.runs.len(), 2);
    let replaced = Run::from_record(&board.runs.iter().find(|entry| entry.id == live.id).unwrap().record).unwrap();
    assert_eq!(replaced.status, RunStatus::Cancelled);
    assert_eq!(replaced.cancelled_by.as_deref(), Some(omgui_jam::USER));
    assert_ne!(board.live_run().unwrap().id, live.id);
    assert_eq!(record(&test.app, &root).config.as_deref(), Some("next"));
}

#[test]
fn approval_cannot_be_reused_with_different_argument_boundaries() {
    let (mut test, root) = jam();
    let task = apply(&mut test, &root, &single("['sh', '-c', 'true', '; touch escaped']"));
    test.run(task);
    assert_eq!(record(&test.app, &root).nodes[0].outcome.as_deref(), Some("pass"));
    write_graph(&mut test, &root, &single("['sh', '-c', 'true ; touch escaped']"));
    assert_eq!(record(&test.app, &root).nodes[0].state, NodeState::Held);
    let cwd = test.app.sessions().get(&root).unwrap().cwd().unwrap();
    assert!(!cwd.join("escaped").exists());
}

#[test]
fn timeout_fails_even_when_the_program_printed_success_json() {
    let (mut test, root) = jam();
    test.app.services.config.edit(|config| config.jam.program_timeout_secs = 1).unwrap();
    for (override_key, timeout_ms) in [("", 1000), ("timeout_ms = 100\n", 100)] {
        let source = single(r#"'''echo '{"outcome":"pass"}'; exec sleep 30'''"#) + override_key;
        let task = apply(&mut test, &root, &source);
        test.run(task);
        let run = record(&test.app, &root);
        assert_eq!(run.nodes[0].state, NodeState::Failed);
        assert_eq!(run.nodes[0].outcome.as_deref(), Some("failed"));
        assert!(run.nodes[0].summary.as_deref().unwrap().contains(&format!("timed out after {timeout_ms} ms")));
    }
}

#[test]
fn cancel_kills_a_running_program() {
    use iced::futures::StreamExt as _;
    use std::process::Command;

    let (mut test, root) = jam();
    let cwd = test.app.sessions().get(&root).unwrap().cwd().unwrap();
    let pid_file = cwd.join("pids");
    let task = apply(&mut test, &root, &single(r#"'''sleep 30 & printf '%s %s\n' "$$" "$!" > pids; wait'''"#));
    let run = record(&test.app, &root);
    let mut stream = iced_runtime::task::into_stream(task).unwrap();
    let worker = test.runtime.spawn(async move { while stream.next().await.is_some() {} });
    test.until("the program publishes both pids", |_| std::fs::read_to_string(&pid_file).is_ok_and(|text| text.ends_with('\n')));
    let pids = std::fs::read_to_string(pid_file).unwrap();
    let (parent, child) = pids.trim().split_once(' ').unwrap();
    let alive = |pid| {
        let state = Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
        // An orphaned zombie has already stopped executing; init removes its PID.
        state.status.success() && !String::from_utf8_lossy(&state.stdout).trim_start().starts_with('Z')
    };
    assert!(alive(parent) && alive(child));
    let task = {
        let _entered = test.runtime.enter();
        (hooks::jam(&test.app).control)(&mut test.app, &root, &run.id, Control::Cancel)
    };
    test.run(task);
    test.until("the program tree is no longer alive", |_| worker.is_finished() && !alive(parent) && !alive(child));
    let run = record(&test.app, &root);
    assert_eq!(run.status, RunStatus::Cancelled);
    assert_eq!(run.nodes[0].state, NodeState::Cancelled);
}

#[test]
fn running_program_is_relaunched_from_the_saved_record() {
    let (mut test, root) = jam();
    let task = apply(&mut test, &root, &single("'echo restarted'"));
    let saved = record(&test.app, &root);
    assert_eq!(saved.nodes[0].state, NodeState::Running);
    drop(task);
    let mut test = test.reopen_booted();
    test.until("the relaunched program finishes the run", |app| matches!(record(app, &root).status, RunStatus::Finished { .. }));
    let finished = record(&test.app, &root);
    assert_eq!(finished.id, saved.id);
    assert_eq!(finished.status, RunStatus::Finished { outcome: Some("pass".into()) });
    assert_eq!(finished.nodes[0].summary.as_deref(), Some("restarted"));
}

fn install_bundle(cwd: &Path, name: &str, source: &str) -> PathBuf {
    let folder = cwd.join(".omp/jams").join(name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(format!("{name}.jam")), source).unwrap();
    omgui_util::fs::canonicalize(folder).unwrap()
}

fn start_bundle(test: &mut TestApp, root: &str, name: &str, replace: bool) -> Task<Message> {
    let _entered = test.runtime.enter();
    (hooks::jam(&test.app).start_config)(&mut test.app, root, name, Default::default(), replace).unwrap()
}

#[test]
fn program_approval_distinguishes_bundles_and_rechecks_a_changed_held_invocation() {
    let (mut test, root) = jam();
    let cwd = test.app.sessions().get(&root).unwrap().cwd().unwrap();
    let source = single("['./check.sh', 'two words']");
    let project = cwd.join("./check.sh");
    std::fs::write(&project, "#!/bin/sh\nprintf 'project:%s\\n' \"$1\"\n").unwrap();
    std::fs::set_permissions(&project, std::fs::Permissions::from_mode(0o755)).unwrap();
    let a = install_bundle(&cwd, "bundle-a", &source).join("./check.sh");
    let b = install_bundle(&cwd, "bundle-b", &source).join("./check.sh");
    std::fs::write(&a, "printf 'bundle A:%s\\n' \"$1\"\n").unwrap();
    std::fs::write(&b, "printf 'bundle B:%s\\n' \"$1\"\n").unwrap();

    let obsolete = json!(["jam-exec-v1", ["./check.sh", "two words"], null, cwd, []]).to_string();
    test.app.services.boards.approve_command(&root, &obsolete).unwrap();
    write_graph(&mut test, &root, &source);
    let held = record(&test.app, &root);
    assert_eq!(held.nodes[0].state, NodeState::Held, "legacy keys must not approve even the project invocation");
    let pending = held.nodes[0].pending.as_ref().unwrap();
    assert_eq!(pending.command, format!("{:?} \"two words\"", project.as_os_str()));
    let project_key = pending.reviewed_key().unwrap();
    approve(&mut test, &root, &held.id, "gate", true);
    assert_eq!(record(&test.app, &root).nodes[0].summary.as_deref(), Some("project:two words"));

    let task = start_bundle(&mut test, &root, "bundle-a", false);
    test.run(task);
    let held = record(&test.app, &root);
    assert_eq!(held.nodes[0].state, NodeState::Held, "project approval must not carry across to a bundle");
    let pending = held.nodes[0].pending.as_ref().unwrap();
    assert!(pending.command.ends_with(&format!(" {:?} \"two words\"", a.as_os_str())), "{}", pending.command);
    let a_key = pending.reviewed_key().unwrap();
    assert_ne!(a_key, project_key);
    approve(&mut test, &root, &held.id, "gate", true);
    assert_eq!(record(&test.app, &root).nodes[0].summary.as_deref(), Some("bundle A:two words"));
    let restarted = start_bundle(&mut test, &root, "bundle-a", false);
    let starting = record(&test.app, &root);
    assert_eq!(starting.nodes[0].state, NodeState::Running);
    drop(restarted);
    let mut test = test.reopen_booted();
    test.until("the same approved bundle invocation runs after restart", |app| {
        let run = record(app, &root);
        run.id == starting.id && run.nodes[0].summary.as_deref() == Some("bundle A:two words")
    });

    let task = start_bundle(&mut test, &root, "bundle-b", false);
    test.run(task);
    let held = record(&test.app, &root);
    assert_eq!(held.nodes[0].state, NodeState::Held, "bundle A approval must not carry across to bundle B");
    let pending = held.nodes[0].pending.as_ref().unwrap();
    assert!(pending.command.ends_with(&format!(" {:?} \"two words\"", b.as_os_str())), "{}", pending.command);
    let stale = pending.reviewed_key().unwrap();
    assert_ne!(stale, a_key);
    std::fs::remove_file(&b).unwrap();
    approve_reviewed(&mut test, &root, &held.id, "gate", true, Some(stale));
    let refreshed = record(&test.app, &root);
    assert_eq!(refreshed.nodes[0].state, NodeState::Held);
    let pending = refreshed.nodes[0].pending.as_ref().unwrap();
    assert_eq!(pending.command, format!("{:?} \"two words\"", project.as_os_str()));
    assert_ne!(pending.reviewed_key().unwrap(), stale);
    assert_ne!(pending.reviewed_key().unwrap(), project_key);
    approve_reviewed(&mut test, &root, &held.id, "gate", true, Some(stale));
    assert_eq!(record(&test.app, &root).nodes[0].state, NodeState::Held, "a queued stale click must not approve the replacement");
    let board = test.app.services.boards.load(&root).unwrap();
    assert!(!board.approved.iter().any(|key| key == stale || Some(key.as_str()) == pending.reviewed_key()));
    approve(&mut test, &root, &held.id, "gate", true);
    let dispatched = record(&test.app, &root);
    assert_eq!(dispatched.nodes[0].summary.as_deref(), Some("project:two words"));
    assert_eq!(dispatched.nodes[0].invocation.as_ref().unwrap().command, pending.command);
}

#[test]
fn graph_apply_does_not_approve_a_bundle_invocation_that_changed_after_review() {
    let (mut test, root) = jam();
    let cwd = test.app.sessions().get(&root).unwrap().cwd().unwrap();
    let folder = install_bundle(&cwd, "bundle", "description = 'Bundle under edit'\n");
    let script = folder.join("check.sh");
    std::fs::write(&script, "echo bundled\n").unwrap();
    let project = cwd.join("check.sh");
    std::fs::write(&project, "#!/bin/sh\necho project\n").unwrap();
    std::fs::set_permissions(&project, std::fs::Permissions::from_mode(0o755)).unwrap();
    let task = start_bundle(&mut test, &root, "bundle", false);
    test.run(task);
    let id = record(&test.app, &root).id;
    let reviewed = ResolvedInvocation::resolve(Some(&["./check.sh".into()]), None, &cwd, &[], Some(&folder));
    std::fs::remove_file(&script).unwrap();
    let task = {
        let _entered = test.runtime.enter();
        (hooks::jam(&test.app).graph_apply)(&mut test.app, &root, Some(&id), &single("['./check.sh']"), false,
            Some(&[reviewed.approval_key().to_owned()])).unwrap()
    };
    test.run(task);
    let run = record(&test.app, &root);
    let [node] = run.nodes.as_slice() else { panic!("expected one program visit") };
    assert_eq!(node.state, NodeState::Held);
    assert_eq!(node.pending.as_ref().unwrap().command, format!("{:?}", cwd.join("./check.sh").as_os_str()));
    assert!(test.app.services.boards.load(&root).unwrap().approved.is_empty());
}

#[test]
fn folder_jam_programs_run_their_scripts_and_sibling_graphs() {
    let mut test = TestApp::test("omp");
    let root = test.session("Run the bundled checks");
    test.app.services.boards.create(&root, "lead", "full").unwrap();
    let cwd = test.app.sessions().get(&root).unwrap().cwd().unwrap();
    let folder = cwd.join(".omp/jams/ci");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("ci.jam"), "[[node]]\nid = 'check'\nrun = ['check.sh', 'first arg']\noutcomes = ['pass', 'fail']\n\
        [[node]]\nid = 'step'\ngraph = 'step'\n[[edge]]\nfrom = 'check'\non = 'pass'\nto = 'step'\n").unwrap();
    std::fs::write(folder.join("step.jam"), "[interface]\noutcomes = ['done']\n[[node]]\nid = 'inner'\nrun = ['inner.sh']\noutcomes = ['done']\n").unwrap();
    // Not executable: runs through `sh` for its extension. Executable: runs directly by its shebang.
    std::fs::write(folder.join("check.sh"), "printf '{\"outcome\":\"pass\",\"summary\":\"%s|%s|%s\"}\\n' \"$JAM_DIR\" \"$1\" \"$PWD\"\n").unwrap();
    std::fs::write(folder.join("inner.sh"), "#!/bin/sh\necho '{\"outcome\":\"done\",\"summary\":\"inner ran\"}'\n").unwrap();
    std::fs::set_permissions(folder.join("inner.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let task = {
        let _entered = test.runtime.enter();
        (hooks::jam(&test.app).start_config)(&mut test.app, &root, "ci", Default::default(), false).unwrap()
    };
    test.run(task);
    let run = record(&test.app, &root);
    let summary = |path: &str| run.nodes.iter().find(|node| node.path == path).and_then(|node| node.summary.clone());
    let folder = omgui_util::fs::canonicalize(folder).unwrap();
    let cwd = omgui_util::fs::canonicalize(cwd).unwrap();
    assert_eq!(summary("check").unwrap(), format!("{}|first arg|{}", folder.display(), cwd.display()));
    assert_eq!(summary("step/inner").as_deref(), Some("inner ran"));
    assert_eq!(run.status, RunStatus::Finished { outcome: Some("done".into()) });
}

#[test]
fn imported_zip_jams_are_listed_and_start() {
    use std::io::Write as _;

    let mut test = TestApp::test("omp");
    let root = test.session("Use a shared jam");
    test.app.services.boards.create(&root, "lead", "full").unwrap();
    let zip_path = test.dir.path().join("shared.zip");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("shared/shared.jam", options).unwrap();
    zip.write_all(b"description = 'From a friend'\n[[node]]\nid = 'hello'\nrun = ['hello.sh']\noutcomes = ['ok']\n").unwrap();
    zip.start_file("shared/hello.sh", options).unwrap();
    zip.write_all(b"echo hello from the folder\n").unwrap();
    zip.finish().unwrap();
    assert_eq!((hooks::jam(&test.app).import)(&test.app, &root, &zip_path).unwrap(), "shared");
    let configs = (hooks::jam(&test.app).configs)(&test.app, &root).unwrap();
    let shared = configs.iter().find(|config| config.name == "shared").unwrap();
    assert_eq!(shared.description, "From a friend");
    assert!((hooks::jam(&test.app).import)(&test.app, &root, &zip_path).unwrap_err().contains("already exists"));
    let task = {
        let _entered = test.runtime.enter();
        (hooks::jam(&test.app).start_config)(&mut test.app, &root, "shared", Default::default(), false).unwrap()
    };
    test.run(task);
    assert_eq!(record(&test.app, &root).nodes[0].summary.as_deref(), Some("hello from the folder"));
}

#[test]
fn status_lines_reach_the_running_node_and_clear_when_it_exits() {
    use iced::futures::StreamExt as _;
    use omgui_jam::run::Status;
    use crate::app::Lifecycle as _;

    let (mut test, root) = jam();
    let cwd = test.app.sessions().get(&root).unwrap().cwd().unwrap();
    let script = r#"'''printf '%s\n' '{"status":"build","step":1,"steps":3}' '{"status":"tests","step":2,"steps":3}'; while [ ! -f go ]; do sleep 0.02; done; echo '{"outcome":"pass"}' '''"#;
    let task = apply(&mut test, &root, &single(script));
    let run = record(&test.app, &root).id;
    let mut stream = iced_runtime::task::into_stream(task).unwrap();
    let mut step = |test: &mut TestApp| -> bool {
        let action = test.runtime.block_on(async { tokio::time::timeout(std::time::Duration::from_secs(10), stream.next()).await })
            .expect("the program task stalled");
        let Some(action) = action else { return false };
        if let iced_runtime::Action::Output(message) = action {
            let task = { let _entered = test.runtime.enter(); test.app.update(message) };
            test.run(task);
        }
        true
    };
    let status = |app: &App| (hooks::jam(app).program_status)(app, &root, &run, "gate").cloned();
    while status(&test.app).is_none() { assert!(step(&mut test), "the program ended before reporting status"); }
    // Lines printed together coalesce into the latest one.
    assert_eq!(status(&test.app), Some(Status { text: "tests".into(), progress: Some((2, 3)) }));
    std::fs::write(cwd.join("go"), "").unwrap();
    while step(&mut test) {}
    assert_eq!(status(&test.app), None);
    assert_eq!(record(&test.app, &root).nodes[0].outcome.as_deref(), Some("pass"));
}
