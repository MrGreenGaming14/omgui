#![cfg(unix)]

mod common;

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use common::{application, start, until};
use omgui_app::{Application, jam::JamAction};
use omgui_contracts_base::tools::{CallCtx, ToolOutput};
use omgui_jam::board::{Board, Boards};
use omgui_jam::graph;
use omgui_jam::run::{Control, NodeState, ResolvedInvocation, Run, RunStatus};
use serde_json::json;

const ROOT: &str = "lead";

struct Jam {
    app: Application,
    directory: tempfile::TempDir,
}

impl Jam {
    async fn new(mode: &str) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let app = Self::open(directory.path());
        start(&app, directory.path(), ROOT).await;
        app.orchestration_boards().unwrap().create(ROOT, "lead", mode).unwrap();
        app.start_orchestration();
        Self { app, directory }
    }

    fn open(directory: &Path) -> Application {
        let app = application(directory);
        app.use_orchestration_boards(Boards::open(&directory.join("boards")).unwrap(), directory.into());
        app
    }

    async fn reopen(self) -> Self {
        let Self { app, directory } = self;
        // Shut down before yielding to the queued program, leaving its running record on disk.
        app.shutdown().await.unwrap();
        drop(app);
        let app = Self::open(directory.path());
        app.start_orchestration();
        Self { app, directory }
    }

    fn cwd(&self) -> &Path { self.directory.path() }

    fn board(&self) -> std::sync::Arc<Board> { self.app.orchestration_boards().unwrap().load(ROOT).unwrap() }

    fn record(&self) -> Run { self.app.jam_run(ROOT, &self.board().runs.last().unwrap().id).unwrap() }

    async fn settle_programs(&self) {
        until(|| self.record().nodes.iter().all(|node| node.state != NodeState::Running).then_some(())).await;
    }

    fn apply(&self, source: &str) {
        self.app.apply_jam_graph(ROOT, None, source, false, None).unwrap();
    }

    async fn approve(&self, run: &str, path: &str, yes: bool) {
        let held = self.record();
        let reviewed = held.nodes.iter().find(|node| node.path == path)
            .and_then(|node| node.pending.as_ref()).and_then(|pending| pending.reviewed_key());
        self.approve_reviewed(run, path, yes, reviewed).await;
    }

    async fn approve_reviewed(&self, run: &str, path: &str, yes: bool, reviewed: Option<&str>) {
        self.app.approve_jam_program(ROOT, run, path, yes, reviewed);
        self.settle_programs().await;
    }

    async fn lead_write(&self, source: &str, run: Option<&str>) -> ToolOutput {
        let spec = self.app.interop_tools().into_iter().find(|tool| tool.name == "jam_graph_write").unwrap();
        let caller = CallCtx { session_id: ROOT.into(), ..Default::default() };
        let args = if let Some(run) = run { json!({ "toml": source, "run": run }) } else { json!({ "toml": source }) };
        tokio::time::timeout(std::time::Duration::from_secs(4), (spec.run)(caller, args)).await.unwrap().unwrap()
    }

    async fn write_graph(&self, source: &str) {
        let result = self.lead_write(source, None).await;
        assert!(!result.is_error, "{}", result.joined_text());
    }

    fn start_bundle(&self, name: &str) {
        self.app.start_jam_config(ROOT, name, Default::default(), false).unwrap();
    }
}

fn single(command: &str) -> String { format!("[[node]]\nid = 'gate'\nrun = {command}\noutcomes = ['pass', 'fail']\n") }

#[tokio::test]
async fn exit_and_last_stdout_json_choose_the_branch() {
    let jam = Jam::new("ask").await;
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
        jam.apply(&source);
        jam.settle_programs().await;
        let run = jam.record();
        let (chosen, other, terminal) = if expected == "pass" { ("success", "failure", "good") } else { ("failure", "success", "bad") };
        assert_eq!(run.status, RunStatus::Finished { outcome: Some(terminal.into()) });
        let gate = run.nodes.iter().find(|node| node.path == "gate").unwrap();
        assert_eq!(gate.outcome.as_deref(), Some(expected));
        assert!(run.nodes.iter().any(|node| node.path == chosen && node.state == NodeState::Done));
        assert!(!run.nodes.iter().any(|node| node.path == other && node.state == NodeState::Done));
        if let Some(summary) = summary {
            assert_eq!(gate.summary.as_deref(), Some(summary));
            assert_eq!(gate.items, ["one", "two"]);
            let board = jam.board();
            let post = board.posts.iter().rev().find(|post| post.title == "gate: fail").unwrap();
            assert_eq!(post.channel, "#main");
            assert_eq!(post.content, summary);
            assert!(board.label(&post.author).starts_with("gate"));
            assert_ne!(post.author, ROOT);
        }
    }
}

#[tokio::test]
async fn agent_commands_are_held_until_approved_and_deny_never_runs() {
    let jam = Jam::new("ask").await;
    let cwd = jam.cwd();
    let source = single(r#"'''printf '%s\n' "$JAM_RUN" "$JAM_NODE" > result'''"#);
    for yes in [false, true] {
        jam.write_graph(&source).await;
        let held = jam.record();
        assert_eq!(held.nodes[0].state, NodeState::Held);
        assert_eq!(held.nodes[0].pending.as_ref().unwrap().cwd, cwd.to_str().unwrap());
        assert!(!cwd.join("result").exists());
        jam.approve(&held.id, "gate", yes).await;
        let ended = jam.record();
        if yes {
            assert_eq!(ended.nodes[0].outcome.as_deref(), Some("pass"));
            assert_eq!(std::fs::read_to_string(cwd.join("result")).unwrap(), format!("{}\ngate\n", held.id));
        } else {
            assert_eq!(ended.nodes[0].outcome.as_deref(), Some("denied"));
            assert_eq!(ended.nodes[0].summary.as_deref(), Some("Denied by the user"));
            assert!(!cwd.join("result").exists());
        }
    }
    let approved = jam.record().id;
    jam.write_graph(&source).await;
    let repeated = until(|| {
        let run = jam.record();
        (run.id != approved && run.status == (RunStatus::Finished { outcome: Some("pass".into()) })).then_some(run)
    }).await;
    assert_eq!(std::fs::read_to_string(cwd.join("result")).unwrap(), format!("{}\ngate\n", repeated.id));
}

#[tokio::test]
async fn tools_mode_holds_programs_and_full_access_releases_them_without_trusting_the_command() {
    let jam = Jam::new("ask").await;
    jam.app.set_jam_permissions(ROOT, "tools");
    jam.write_graph(&single("'echo held'")).await;
    assert_eq!(jam.record().nodes[0].state, NodeState::Held);
    jam.app.set_jam_permissions(ROOT, "full");
    jam.settle_programs().await;
    let resumed = jam.record();
    assert_eq!(resumed.nodes[0].summary.as_deref(), Some("held"));
    assert_eq!(resumed.nodes[0].approval.as_deref(), Some("Approved by jam mode"));
    jam.write_graph(&single("'echo immediate'")).await;
    let immediate = until(|| {
        let run = jam.record();
        (run.nodes[0].summary.as_deref() == Some("immediate")).then_some(run)
    }).await;
    assert_eq!(immediate.nodes[0].approval.as_deref(), Some("Approved by jam mode"));
    assert!(jam.board().approved.is_empty());
    jam.app.set_jam_permissions(ROOT, "ask");
    jam.write_graph(&single("'echo held'")).await;
    assert_eq!(jam.record().nodes[0].state, NodeState::Held);
}

#[tokio::test]
async fn deny_fires_its_edge_without_running_the_rejected_command() {
    let jam = Jam::new("ask").await;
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
    jam.write_graph(&source).await;
    let live = jam.record();
    jam.approve(&live.id, "gate", false).await;
    let branched = jam.record();
    assert_eq!(branched.nodes[0].outcome.as_deref(), Some("denied"));
    assert!(branched.nodes.iter().any(|node| node.path == "fallback" && node.state == NodeState::Held));
    jam.approve(&live.id, "fallback", true).await;
    assert_eq!(jam.record().status, RunStatus::Finished { outcome: Some("recovered".into()) });
    assert!(!jam.cwd().join("rejected").exists());
}

#[tokio::test]
async fn applying_unrelated_graph_edits_does_not_approve_a_held_program() {
    let jam = Jam::new("ask").await;
    let original = single("['touch', 'needs-review']");
    jam.write_graph(&original).await;
    let held = jam.record();
    let pending = held.nodes[0].pending.as_ref().unwrap();
    let held_key = pending.reviewed_key().unwrap();
    let draft = original + "\n[[node]]\nid = 'other'\nrun = ['true']\noutcomes = ['checked']\n";
    jam.app.apply_jam_graph(ROOT, Some(&held.id), &draft, false, None).unwrap();
    jam.settle_programs().await;
    let applied = jam.record();
    assert_eq!(applied.nodes[0].state, NodeState::Held);
    assert_eq!(applied.nodes.iter().find(|node| node.path == "other").unwrap().outcome.as_deref(), Some("checked"));
    assert!(!jam.board().approved.iter().any(|key| key == held_key));
    assert!(!jam.cwd().join("needs-review").exists());
}

#[tokio::test]
async fn lead_cannot_start_another_live_run_but_user_can_replace_it() {
    let jam = Jam::new("ask").await;
    let source = format!("name = 'Original check'\n{}", single("['true']"));
    jam.write_graph(&source).await;
    let live = jam.record();
    let next = single("['false']");
    let refused = jam.lead_write(&next, None).await;
    assert!(refused.is_error, "{}", refused.joined_text());
    assert!(refused.joined_text().contains("Original check"));
    let next = graph::parse(Path::new("next.toml"), &next).unwrap();
    jam.app.save_jam_config(ROOT, "next", &next, false).unwrap();
    let refused = jam.app.start_jam_config(ROOT, "next", Default::default(), false).unwrap_err();
    assert!(refused.contains("Original check"), "{refused}");
    assert!(jam.app.start_jam_config(ROOT, "missing", Default::default(), true).is_err());
    let board = jam.board();
    assert_eq!(board.runs.len(), 1);
    assert_eq!(board.live_run().unwrap().id, live.id);
    let amended = source + "\n[[node]]\nid = 'another'\nrun = ['false']\noutcomes = ['checked']\n";
    let revised = jam.lead_write(&amended, Some(&live.id)).await;
    assert!(!revised.is_error, "{}", revised.joined_text());
    let revised = jam.record();
    assert_eq!(revised.id, live.id);
    assert_eq!(revised.nodes.iter().find(|node| node.path == "another").unwrap().added_by.as_deref(), Some("lead"));

    jam.app.start_jam_config(ROOT, "next", Default::default(), true).unwrap();
    let board = jam.board();
    assert_eq!(board.runs.len(), 2);
    let replaced = jam.app.jam_run(ROOT, &live.id).unwrap();
    assert_eq!(replaced.status, RunStatus::Cancelled);
    assert_eq!(replaced.cancelled_by.as_deref(), Some(omgui_jam::USER));
    assert_ne!(board.live_run().unwrap().id, live.id);
    assert_eq!(jam.record().config.as_deref(), Some("next"));
}

#[tokio::test]
async fn desktop_reviews_are_scoped_to_one_held_invocation_and_recheck_the_directory() {
    let directory = tempfile::tempdir().unwrap();
    let app = Jam::open(directory.path());
    let cwd = directory.path().join("current");
    let first = directory.path().join("first");
    let second = directory.path().join("second");
    for dir in [&first, &second] { std::fs::create_dir(dir).unwrap(); }
    std::os::unix::fs::symlink(&first, &cwd).unwrap();
    start(&app, &cwd, ROOT).await;
    app.orchestration_boards().unwrap().create(ROOT, "lead", "ask").unwrap();
    app.start_orchestration();
    let jam = Jam { app, directory };
    let source = single("['/bin/sh', '-c', 'echo once >> receipt; echo proof']");
    jam.write_graph(&source).await;
    let snapshot = || {
        let text = jam.app.session_jam_reviews_since(ROOT, None).unwrap().unwrap();
        assert!(!text.contains("jam-exec-v2"));
        serde_json::from_str::<serde_json::Value>(&text).unwrap()
    };
    let review = |read: &serde_json::Value, allow| jam.app.session_jam_action(ROOT, JamAction::Review {
        run: read["run"].as_str().unwrap().into(), path: "gate".into(), allow,
        token: read["programs"][0]["token"].as_str().unwrap().into(),
    });
    let held = snapshot();
    assert_eq!(held["programs"][0]["cwd"], cwd.to_str().unwrap());
    assert_eq!(held["programs"][0]["command"], r#""/bin/sh" "-c" "echo once >> receipt; echo proof""#);
    assert!(jam.app.session_jam_reviews_since(ROOT, held["revision"].as_str()).unwrap().is_none());
    std::fs::remove_file(&cwd).unwrap();
    std::os::unix::fs::symlink(&second, &cwd).unwrap();
    assert!(review(&held, true).is_err());
    let changed = snapshot();
    assert_ne!(held["programs"][0]["token"], changed["programs"][0]["token"]);
    assert!(review(&held, false).is_err());
    assert!(!first.join("receipt").exists() && !second.join("receipt").exists());
    review(&changed, true).unwrap();
    assert!(review(&changed, true).is_err());
    jam.settle_programs().await;
    let done = snapshot();
    assert_eq!(done["programs"][0]["exit"], 0);
    assert_eq!(done["programs"][0]["output"], "proof");
    assert_eq!(done["programs"][0]["outcome"], "pass");
    assert_eq!(std::fs::read_to_string(second.join("receipt")).unwrap(), "once\n");
    jam.write_graph(&source).await;
    jam.settle_programs().await;
    assert_eq!(std::fs::read_to_string(second.join("receipt")).unwrap(), "once\nonce\n");
    jam.write_graph(&source.replace("echo proof", "echo new")).await;
    let fresh = snapshot();
    assert_ne!(fresh["run"], changed["run"]);
    assert!(review(&changed, true).is_err());
    review(&fresh, false).unwrap();
    assert_eq!(snapshot()["programs"][0]["outcome"], "denied");
    assert_eq!(std::fs::read_to_string(second.join("receipt")).unwrap(), "once\nonce\n");
    jam.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn approval_cannot_be_reused_with_different_argument_boundaries() {
    let jam = Jam::new("ask").await;
    jam.apply(&single("['sh', '-c', 'true', '; touch escaped']"));
    jam.settle_programs().await;
    assert_eq!(jam.record().nodes[0].outcome.as_deref(), Some("pass"));
    jam.write_graph(&single("['sh', '-c', 'true ; touch escaped']")).await;
    assert_eq!(jam.record().nodes[0].state, NodeState::Held);
    assert!(!jam.cwd().join("escaped").exists());
}

#[tokio::test]
async fn timeout_fails_even_when_the_program_printed_success_json() {
    let jam = Jam::new("ask").await;
    jam.app.config().edit(|config| config.jam.program_timeout_secs = 1).unwrap();
    for (override_key, timeout_ms) in [("", 1000), ("timeout_ms = 100\n", 100)] {
        let source = single(r#"'''echo '{"outcome":"pass"}'; exec sleep 30'''"#) + override_key;
        jam.apply(&source);
        jam.settle_programs().await;
        let run = jam.record();
        assert_eq!(run.nodes[0].state, NodeState::Failed);
        assert_eq!(run.nodes[0].outcome.as_deref(), Some("failed"));
        assert!(run.nodes[0].summary.as_deref().unwrap().contains(&format!("timed out after {timeout_ms} ms")));
        assert!(run.incidents.is_empty(), "the documented timeout is a graph failure, not an incident");
    }
}

#[tokio::test]
async fn cancel_kills_a_running_program() {
    use std::process::Command;

    let jam = Jam::new("ask").await;
    let pid_file = jam.cwd().join("pids");
    jam.apply(&single(r#"'''sleep 30 & printf '%s %s\n' "$$" "$!" > pids; wait'''"#));
    let run = jam.record();
    let pids = until(|| std::fs::read_to_string(&pid_file).ok().filter(|text| text.ends_with('\n'))).await;
    let (parent, child) = pids.trim().split_once(' ').unwrap();
    let alive = |pid| {
        let state = Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
        // An orphaned zombie has already stopped executing; init removes its PID.
        state.status.success() && !String::from_utf8_lossy(&state.stdout).trim_start().starts_with('Z')
    };
    assert!(alive(parent) && alive(child));
    jam.app.control_jam(ROOT, &run.id, Control::Cancel);
    until(|| (!alive(parent) && !alive(child)).then_some(())).await;
    let run = jam.record();
    assert_eq!(run.status, RunStatus::Cancelled);
    assert_eq!(run.nodes[0].state, NodeState::Cancelled);
}

#[tokio::test]
async fn running_program_is_relaunched_from_the_saved_record() {
    let jam = Jam::new("ask").await;
    jam.apply(&single("'echo restarted'"));
    let saved = jam.record();
    assert_eq!(saved.nodes[0].state, NodeState::Running);
    let jam = jam.reopen().await;
    let finished = until(|| {
        let run = jam.record();
        matches!(run.status, RunStatus::Finished { .. }).then_some(run)
    }).await;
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

#[tokio::test]
async fn program_approval_distinguishes_bundles_and_rechecks_a_changed_held_invocation() {
    let jam = Jam::new("ask").await;
    let cwd = jam.cwd();
    let source = single("['./check.sh', 'two words']");
    let project = cwd.join("./check.sh");
    std::fs::write(&project, "#!/bin/sh\nprintf 'project:%s\\n' \"$1\"\n").unwrap();
    std::fs::set_permissions(&project, std::fs::Permissions::from_mode(0o755)).unwrap();
    let a = install_bundle(cwd, "bundle-a", &source).join("./check.sh");
    let b = install_bundle(cwd, "bundle-b", &source).join("./check.sh");
    std::fs::write(&a, "printf 'bundle A:%s\\n' \"$1\"\n").unwrap();
    std::fs::write(&b, "printf 'bundle B:%s\\n' \"$1\"\n").unwrap();

    let obsolete = json!(["jam-exec-v1", ["./check.sh", "two words"], null, cwd, []]).to_string();
    jam.app.orchestration_boards().unwrap().approve_command(ROOT, &obsolete).unwrap();
    jam.write_graph(&source).await;
    let held = jam.record();
    assert_eq!(held.nodes[0].state, NodeState::Held, "legacy keys must not approve even the project invocation");
    let pending = held.nodes[0].pending.as_ref().unwrap();
    assert_eq!(pending.command, format!("{:?} \"two words\"", project.as_os_str()));
    let project_key = pending.reviewed_key().unwrap();
    jam.approve(&held.id, "gate", true).await;
    assert_eq!(jam.record().nodes[0].summary.as_deref(), Some("project:two words"));

    jam.start_bundle("bundle-a");
    let held = jam.record();
    assert_eq!(held.nodes[0].state, NodeState::Held, "project approval must not carry across to a bundle");
    let pending = held.nodes[0].pending.as_ref().unwrap();
    assert!(pending.command.ends_with(&format!(" {:?} \"two words\"", a.as_os_str())), "{}", pending.command);
    let a_key = pending.reviewed_key().unwrap();
    assert_ne!(a_key, project_key);
    jam.approve(&held.id, "gate", true).await;
    assert_eq!(jam.record().nodes[0].summary.as_deref(), Some("bundle A:two words"));
    jam.start_bundle("bundle-a");
    let starting = jam.record();
    assert_eq!(starting.nodes[0].state, NodeState::Running);
    let jam = jam.reopen().await;
    until(|| {
        let run = jam.record();
        (run.id == starting.id && run.nodes[0].summary.as_deref() == Some("bundle A:two words")).then_some(())
    }).await;

    jam.start_bundle("bundle-b");
    let held = jam.record();
    assert_eq!(held.nodes[0].state, NodeState::Held, "bundle A approval must not carry across to bundle B");
    let pending = held.nodes[0].pending.as_ref().unwrap();
    assert!(pending.command.ends_with(&format!(" {:?} \"two words\"", b.as_os_str())), "{}", pending.command);
    let stale = pending.reviewed_key().unwrap();
    assert_ne!(stale, a_key);
    std::fs::remove_file(&b).unwrap();
    jam.approve_reviewed(&held.id, "gate", true, Some(stale)).await;
    let refreshed = jam.record();
    assert_eq!(refreshed.nodes[0].state, NodeState::Held);
    let pending = refreshed.nodes[0].pending.as_ref().unwrap();
    assert_eq!(pending.command, format!("{:?} \"two words\"", project.as_os_str()));
    assert_ne!(pending.reviewed_key().unwrap(), stale);
    assert_ne!(pending.reviewed_key().unwrap(), project_key);
    jam.approve_reviewed(&held.id, "gate", true, Some(stale)).await;
    assert_eq!(jam.record().nodes[0].state, NodeState::Held, "a queued stale click must not approve the replacement");
    assert!(!jam.board().approved.iter().any(|key| key == stale || Some(key.as_str()) == pending.reviewed_key()));
    jam.approve(&held.id, "gate", true).await;
    let dispatched = jam.record();
    assert_eq!(dispatched.nodes[0].summary.as_deref(), Some("project:two words"));
    assert_eq!(dispatched.nodes[0].invocation.as_ref().unwrap().command, pending.command);
}

#[tokio::test]
async fn graph_apply_does_not_approve_a_bundle_invocation_that_changed_after_review() {
    let jam = Jam::new("ask").await;
    let cwd = jam.cwd();
    let folder = install_bundle(cwd, "bundle", "description = 'Bundle under edit'\n");
    let script = folder.join("check.sh");
    std::fs::write(&script, "echo bundled\n").unwrap();
    let project = cwd.join("check.sh");
    std::fs::write(&project, "#!/bin/sh\necho project\n").unwrap();
    std::fs::set_permissions(&project, std::fs::Permissions::from_mode(0o755)).unwrap();
    jam.start_bundle("bundle");
    let id = jam.record().id;
    let reviewed = ResolvedInvocation::resolve(Some(&["./check.sh".into()]), None, cwd, &[], Some(&folder));
    std::fs::remove_file(&script).unwrap();
    jam.app.apply_jam_graph(ROOT, Some(&id), &single("['./check.sh']"), false,
        Some(&[reviewed.approval_key().to_owned()])).unwrap();
    let run = jam.record();
    let [node] = run.nodes.as_slice() else { panic!("expected one program visit") };
    assert_eq!(node.state, NodeState::Held);
    assert_eq!(node.pending.as_ref().unwrap().command, format!("{:?}", cwd.join("./check.sh").as_os_str()));
    assert!(jam.board().approved.is_empty());
}

#[tokio::test]
async fn folder_jam_programs_run_their_scripts_and_sibling_graphs() {
    let jam = Jam::new("full").await;
    let cwd = jam.cwd();
    let folder = cwd.join(".omp/jams/ci");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("ci.jam"), "[[node]]\nid = 'check'\nrun = ['check.sh', 'first arg']\noutcomes = ['pass', 'fail']\n\
        [[node]]\nid = 'step'\ngraph = 'step'\n[[edge]]\nfrom = 'check'\non = 'pass'\nto = 'step'\n").unwrap();
    std::fs::write(folder.join("step.jam"), "[interface]\noutcomes = ['done']\n[[node]]\nid = 'inner'\nrun = ['inner.sh']\noutcomes = ['done']\n").unwrap();
    // Not executable: runs through `sh` for its extension. Executable: runs directly by its shebang.
    std::fs::write(folder.join("check.sh"), "printf '{\"outcome\":\"pass\",\"summary\":\"%s|%s|%s\"}\\n' \"$JAM_DIR\" \"$1\" \"$PWD\"\n").unwrap();
    std::fs::write(folder.join("inner.sh"), "#!/bin/sh\necho '{\"outcome\":\"done\",\"summary\":\"inner ran\"}'\n").unwrap();
    std::fs::set_permissions(folder.join("inner.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    jam.start_bundle("ci");
    jam.settle_programs().await;
    let run = jam.record();
    let summary = |path: &str| run.nodes.iter().find(|node| node.path == path).and_then(|node| node.summary.as_deref());
    let folder = omgui_util::fs::canonicalize(folder).unwrap();
    let cwd = omgui_util::fs::canonicalize(cwd).unwrap();
    assert_eq!(summary("check").unwrap(), format!("{}|first arg|{}", folder.display(), cwd.display()));
    assert_eq!(summary("step/inner"), Some("inner ran"));
    assert_eq!(run.status, RunStatus::Finished { outcome: Some("done".into()) });
}

#[tokio::test]
async fn imported_zip_jams_are_listed_and_start() {
    use std::io::Write as _;

    let jam = Jam::new("full").await;
    let zip_path = jam.cwd().join("shared.zip");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("shared/shared.jam", options).unwrap();
    zip.write_all(b"description = 'From a friend'\n[[node]]\nid = 'hello'\nrun = ['hello.sh']\noutcomes = ['ok']\n").unwrap();
    zip.start_file("shared/hello.sh", options).unwrap();
    zip.write_all(b"echo hello from the folder\n").unwrap();
    zip.finish().unwrap();
    assert_eq!(jam.app.import_jam_config(ROOT, &zip_path).unwrap(), "shared");
    let configs = jam.app.jam_configs(ROOT).unwrap();
    let shared = configs.iter().find(|config| config.name == "shared").unwrap();
    assert_eq!(shared.description, "From a friend");
    assert!(jam.app.import_jam_config(ROOT, &zip_path).unwrap_err().contains("already exists"));
    jam.start_bundle("shared");
    jam.settle_programs().await;
    assert_eq!(jam.record().nodes[0].summary.as_deref(), Some("hello from the folder"));
}

#[tokio::test]
async fn status_lines_reach_the_running_node_and_clear_when_it_exits() {
    use omgui_jam::run::Status;

    let jam = Jam::new("ask").await;
    let script = r#"'''printf '%s\n' '{"status":"build","step":1,"steps":3}' '{"status":"tests","step":2,"steps":3}'; while [ ! -f go ]; do sleep 0.02; done; echo '{"outcome":"pass"}' '''"#;
    jam.apply(&single(script));
    let run = jam.record().id;
    let status = || jam.app.jam_program_status(ROOT, &run, "gate");
    // Lines printed together coalesce into the latest one.
    assert_eq!(until(status).await, Status { text: "tests".into(), progress: Some((2, 3)) });
    std::fs::write(jam.cwd().join("go"), "").unwrap();
    jam.settle_programs().await;
    assert_eq!(status(), None);
    assert_eq!(jam.record().nodes[0].outcome.as_deref(), Some("pass"));
}
