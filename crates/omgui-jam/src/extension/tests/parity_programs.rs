#![cfg(unix)]

use super::*;
use crate::{graph, run::{NodeState, ResolvedInvocation, RunStatus}};
use omgui_ext_api::{Invocation, ProcessResult};
use std::{os::unix::fs::PermissionsExt as _, process::{Command, Stdio}};

const ROOT: &str = "lead";

struct Programs {
    app: Fixture,
    directory: tempfile::TempDir,
}

impl Programs {
    fn new(mode: &str) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let app = Fixture::new(directory.path());
        app.open();
        app.boards().set_permissions(ROOT, mode).unwrap();
        Self { app, directory }
    }

    fn reopen(&self) {
        self.app.request(ExtensionCall::Deactivate {}).unwrap();
        self.app.host.borrow_mut().queue.clear();
        self.app.request(ExtensionCall::Activate {}).unwrap();
    }

    fn cwd(&self) -> &Path { self.directory.path() }
    fn board(&self) -> std::sync::Arc<Board> { self.app.boards().load(ROOT).unwrap() }
    fn record(&self) -> Run { self.app.latest() }
    fn library(&self, request: Value) -> RpcResult {
        self.app.action(ROOT, "jamLibrary", json!({"request": request}), true)
    }
    fn permissions(&self, mode: &str) {
        self.library(json!({"kind":"permissions", "mode":mode})).unwrap();
    }

    fn runtime<T>(&self, f: impl FnOnce(&mut Runtime) -> T) -> T {
        let mut jam = self.app.jam.borrow_mut();
        let (services, state) = jam.active.as_mut().unwrap();
        let mut host = self.app.host.borrow_mut();
        let mut runtime = Runtime { host: RefCell::new(&mut *host), services, state };
        let result = f(&mut runtime);
        runtime.flush();
        result
    }
    fn apply_graph(&self, id: Option<&str>, source: &str, keys: Option<&[String]>) {
        self.runtime(|app| {
            let (_, effects) = runner::apply_graph(app, ROOT, id, source, false, keys).unwrap();
            app.launch(effects);
        });
    }
    fn apply(&self, source: &str) { self.apply_graph(None, source, None); }
    fn start(&self, name: &str, replace: bool) -> Result<(), String> {
        self.runtime(|app| {
            let effects = runner::start_config(app, ROOT, name, Default::default(), replace)?;
            app.launch(effects);
            Ok(())
        })
    }
    fn start_bundle(&self, name: &str) { self.start(name, false).unwrap(); }
    fn review(&self, path: &str, allow: bool) -> Value {
        let read = self.app.action(ROOT, "reviews", json!({}), false).unwrap();
        let snapshot: Value = serde_json::from_str(read.as_str().unwrap()).unwrap();
        let node = snapshot["programs"].as_array().unwrap().iter().find(|p| p["path"] == path).unwrap();
        json!({"action":{"kind":"review", "run":snapshot["run"], "path":path, "allow":allow, "token":node["token"]}})
    }
    fn approve(&self, path: &str, allow: bool) {
        self.app.action(ROOT, "jamReview", self.review(path, allow), true).unwrap();
        self.settle_programs();
    }

    fn launch(&self) -> (String, Invocation) {
        let before = self.app.host.borrow().invocations.len();
        assert_eq!(self.app.admit(true), "launched");
        let host = self.app.host.borrow();
        assert_eq!(host.invocations.len(), before + 1);
        let invocation = Invocation::deserialize(&host.invocations[before]).unwrap();
        (format!("approval-{}", host.approvals.len()), invocation)
    }
    fn command(invocation: &Invocation) -> Command {
        let mut command = Command::new(&invocation.executable);
        command.args(&invocation.args).current_dir(&invocation.cwd)
            .envs(invocation.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        command
    }
    fn completed(&self, request: &str, output: std::process::Output) {
        let result = ProcessResult {
            code: output.status.code(), stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(), fault: false,
        };
        self.app.hook("process", json!({"request":request, "result":result})).unwrap();
    }
    fn execute(&self) {
        let (request, invocation) = self.launch();
        self.completed(&request, Self::command(&invocation).output().unwrap());
    }
    fn settle_programs(&self) {
        while !self.app.host.borrow().queue.is_empty() { self.execute(); }
        assert!(self.record().nodes.iter().all(|n| n.state != NodeState::Running));
    }
}

fn single(command: &str) -> String { format!("[[node]]\nid = 'gate'\nrun = {command}\noutcomes = ['pass', 'fail']\n") }

#[test]
fn desktop_reviews_are_scoped_to_one_held_invocation_and_recheck_the_directory() {
    let jam = Programs::new("ask");
    let cwd = jam.cwd().join("current");
    let first = jam.cwd().join("first");
    let second = jam.cwd().join("second");
    for dir in [&first, &second] { std::fs::create_dir(dir).unwrap(); }
    std::os::unix::fs::symlink(&first, &cwd).unwrap();
    jam.app.host.borrow_mut().cwd = cwd.clone();
    let source = single("['/bin/sh', '-c', 'echo once >> receipt; echo proof']");
    jam.app.graph(&source);
    let snapshot = || {
        let text = jam.app.action(ROOT, "reviews", json!({}), false).unwrap();
        assert!(!text.as_str().unwrap().contains("jam-exec-v2"));
        serde_json::from_str::<Value>(text.as_str().unwrap()).unwrap()
    };
    let review = |read: &serde_json::Value, allow| jam.app.action(ROOT, "jamReview", json!({"action":actions::JamAction::Review {
        run: read["run"].as_str().unwrap().into(), path: "gate".into(), allow,
        token: read["programs"][0]["token"].as_str().unwrap().into(),
    }}), true);
    let held = snapshot();
    assert_eq!(held["programs"][0]["cwd"], cwd.to_str().unwrap());
    assert_eq!(held["programs"][0]["command"], r#""/bin/sh" "-c" "echo once >> receipt; echo proof""#);
    assert!(jam.app.action(ROOT, "reviews", json!({"known":held["revision"]}), false).unwrap().is_null());
    std::fs::remove_file(&cwd).unwrap();
    std::os::unix::fs::symlink(&second, &cwd).unwrap();
    assert!(review(&held, true).is_err());
    let changed = snapshot();
    assert_ne!(held["programs"][0]["token"], changed["programs"][0]["token"]);
    assert!(review(&held, false).is_err());
    assert!(!first.join("receipt").exists() && !second.join("receipt").exists());
    review(&changed, true).unwrap();
    assert!(review(&changed, true).is_err());
    jam.settle_programs();
    let done = snapshot();
    assert_eq!(done["programs"][0]["exit"], 0);
    assert_eq!(done["programs"][0]["output"], "proof");
    assert_eq!(done["programs"][0]["outcome"], "pass");
    assert_eq!(std::fs::read_to_string(second.join("receipt")).unwrap(), "once\n");
    jam.app.graph(&source);
    jam.settle_programs();
    assert_eq!(std::fs::read_to_string(second.join("receipt")).unwrap(), "once\nonce\n");
    jam.app.graph(&source.replace("echo proof", "echo new"));
    let fresh = snapshot();
    assert_ne!(fresh["run"], changed["run"]);
    assert!(review(&changed, true).is_err());
    review(&fresh, false).unwrap();
    assert_eq!(snapshot()["programs"][0]["outcome"], "denied");
    assert_eq!(std::fs::read_to_string(second.join("receipt")).unwrap(), "once\nonce\n");
}

#[test]
fn approval_cannot_be_reused_with_different_argument_boundaries() {
    let jam = Programs::new("ask");
    jam.apply(&single("['sh', '-c', 'true', '; touch escaped']"));
    jam.settle_programs();
    assert_eq!(jam.record().nodes[0].outcome.as_deref(), Some("pass"));
    jam.app.graph(&single("['sh', '-c', 'true ; touch escaped']"));
    assert_eq!(jam.record().nodes[0].state, NodeState::Held);
    assert!(!jam.cwd().join("escaped").exists());
}

#[test]
fn exit_and_last_stdout_json_choose_the_branch() {
    let jam = Programs::new("ask");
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
        jam.settle_programs();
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

#[test]
fn agent_commands_are_held_until_approved_and_deny_never_runs() {
    let jam = Programs::new("ask");
    let cwd = jam.cwd();
    let source = single(r#"'''printf '%s\n' "$JAM_RUN" "$JAM_NODE" > result'''"#);
    for yes in [false, true] {
        jam.app.graph(&source);
        let held = jam.record();
        assert_eq!(held.nodes[0].state, NodeState::Held);
        assert_eq!(held.nodes[0].pending.as_ref().unwrap().cwd, cwd.to_str().unwrap());
        assert!(!cwd.join("result").exists());
        jam.approve("gate", yes);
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
    jam.app.graph(&source);
    jam.settle_programs();
    let repeated = jam.record();
    assert_ne!(repeated.id, approved);
    assert_eq!(repeated.status, RunStatus::Finished { outcome: Some("pass".into()) });
    assert_eq!(std::fs::read_to_string(cwd.join("result")).unwrap(), format!("{}\ngate\n", repeated.id));
}

#[test]
fn tools_mode_holds_programs_and_full_access_releases_them_without_trusting_the_command() {
    let jam = Programs::new("ask");
    jam.permissions("tools");
    jam.app.graph(&single("'echo held'"));
    assert_eq!(jam.record().nodes[0].state, NodeState::Held);
    jam.permissions("full");
    jam.settle_programs();
    let resumed = jam.record();
    assert_eq!(resumed.nodes[0].summary.as_deref(), Some("held"));
    assert_eq!(resumed.nodes[0].approval.as_deref(), Some("Approved by jam mode"));
    jam.app.graph(&single("'echo immediate'"));
    jam.settle_programs();
    let immediate = jam.record();
    assert_eq!(immediate.nodes[0].summary.as_deref(), Some("immediate"));
    assert_eq!(immediate.nodes[0].approval.as_deref(), Some("Approved by jam mode"));
    assert!(jam.board().approved.is_empty());
    jam.permissions("ask");
    jam.app.graph(&single("'echo held'"));
    assert_eq!(jam.record().nodes[0].state, NodeState::Held);
}

#[test]
fn deny_fires_its_edge_without_running_the_rejected_command() {
    let jam = Programs::new("ask");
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
    jam.app.graph(&source);
    jam.approve("gate", false);
    let branched = jam.record();
    assert_eq!(branched.nodes[0].outcome.as_deref(), Some("denied"));
    assert!(branched.nodes.iter().any(|node| node.path == "fallback" && node.state == NodeState::Held));
    jam.approve("fallback", true);
    assert_eq!(jam.record().status, RunStatus::Finished { outcome: Some("recovered".into()) });
    assert!(!jam.cwd().join("rejected").exists());
}

#[test]
fn applying_unrelated_graph_edits_does_not_approve_a_held_program() {
    let jam = Programs::new("ask");
    let original = single("['touch', 'needs-review']");
    jam.app.graph(&original);
    let held = jam.record();
    let pending = held.nodes[0].pending.as_ref().unwrap();
    let held_key = pending.reviewed_key().unwrap();
    let draft = original + "\n[[node]]\nid = 'other'\nrun = ['true']\noutcomes = ['checked']\n";
    jam.apply_graph(Some(&held.id), &draft, None);
    jam.settle_programs();
    let applied = jam.record();
    assert_eq!(applied.nodes[0].state, NodeState::Held);
    assert_eq!(applied.nodes.iter().find(|node| node.path == "other").unwrap().outcome.as_deref(), Some("checked"));
    assert!(!jam.board().approved.iter().any(|key| key == held_key));
    assert!(!jam.cwd().join("needs-review").exists());
}

#[test]
fn lead_cannot_start_another_live_run_but_user_can_replace_it() {
    let jam = Programs::new("ask");
    let source = format!("name = 'Original check'\n{}", single("['true']"));
    jam.app.graph(&source);
    let live = jam.record();
    let next = single("['false']");
    let refused = jam.app.tool(ROOT, "jam_graph_write", json!({"toml":next})).unwrap_err();
    assert!(refused.contains("Original check"), "{refused}");
    let next = graph::parse(Path::new("next.toml"), &next).unwrap();
    jam.runtime(|app| runner::save_config(app, ROOT, "next", &next, false)).unwrap();
    let refused = jam.start("next", false).unwrap_err();
    assert!(refused.contains("Original check"), "{refused}");
    assert!(jam.start("missing", true).is_err());
    let board = jam.board();
    assert_eq!(board.runs.len(), 1);
    assert_eq!(board.live_run().unwrap().id, live.id);
    let amended = source + "\n[[node]]\nid = 'another'\nrun = ['false']\noutcomes = ['checked']\n";
    jam.app.tool(ROOT, "jam_graph_write", json!({"toml":amended,"run":live.id})).unwrap();
    let revised = jam.record();
    assert_eq!(revised.id, live.id);
    assert_eq!(revised.nodes.iter().find(|node| node.path == "another").unwrap().added_by.as_deref(), Some("lead"));

    jam.start("next", true).unwrap();
    let board = jam.board();
    assert_eq!(board.runs.len(), 2);
    let replaced = jam.app.runs().load(ROOT, &live.id).unwrap();
    assert_eq!(replaced.status, RunStatus::Cancelled);
    assert_eq!(replaced.cancelled_by.as_deref(), Some(crate::USER));
    assert_ne!(board.live_run().unwrap().id, live.id);
    assert_eq!(jam.record().config.as_deref(), Some("next"));
}

#[test]
fn timeout_fails_even_when_the_program_printed_success_json() {
    let jam = Programs::new("ask");
    jam.app.request(ExtensionCall::Settings { settings: json!({"program_timeout_secs":1}) }).unwrap();
    for (override_key, timeout_ms) in [("", 1000), ("timeout_ms = 100\n", 100)] {
        let source = single(r#"'''echo '{"outcome":"pass"}'; exec sleep 30'''"#) + override_key;
        jam.apply(&source);
        let (request, invocation) = jam.launch();
        assert_eq!(invocation.timeout_ms, timeout_ms);
        let mut child = Programs::command(&invocation).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(invocation.timeout_ms));
        child.kill().unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.stdout, b"{\"outcome\":\"pass\"}\n");
        let result = ProcessResult {
            code: output.status.code(), stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: format!("Program timed out after {} ms", invocation.timeout_ms), fault: false,
        };
        jam.app.hook("process", json!({"request":request,"result":result})).unwrap();
        let run = jam.record();
        assert_eq!(run.nodes[0].state, NodeState::Failed);
        assert_eq!(run.nodes[0].outcome.as_deref(), Some("failed"));
        assert!(run.nodes[0].summary.as_deref().unwrap().contains(&format!("timed out after {timeout_ms} ms")));
        assert!(run.incidents.is_empty(), "the documented timeout is a graph failure, not an incident");
    }
}

#[test]
fn running_program_is_relaunched_from_the_saved_record() {
    let jam = Programs::new("ask");
    jam.apply(&single("'echo restarted'"));
    let saved = jam.record();
    assert_eq!(saved.nodes[0].state, NodeState::Running);
    jam.reopen();
    jam.settle_programs();
    let finished = jam.record();
    assert_eq!(finished.id, saved.id);
    assert_eq!(finished.status, RunStatus::Finished { outcome: Some("pass".into()) });
    assert_eq!(finished.nodes[0].summary.as_deref(), Some("restarted"));
}

fn install_bundle(cwd: &Path, name: &str, source: &str) -> PathBuf {
    let folder = cwd.join(".omp/jams").join(name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(format!("{name}.jam")), source).unwrap();
    omgui_exec::paths::canonicalize(folder).unwrap()
}

#[test]
fn program_approval_distinguishes_bundles_and_rechecks_a_changed_held_invocation() {
    let jam = Programs::new("ask");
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
    jam.app.boards().approve_command(ROOT, &obsolete).unwrap();
    jam.app.graph(&source);
    let held = jam.record();
    assert_eq!(held.nodes[0].state, NodeState::Held, "legacy keys must not approve even the project invocation");
    let pending = held.nodes[0].pending.as_ref().unwrap();
    assert_eq!(pending.command, format!("{:?} \"two words\"", project.as_os_str()));
    let project_key = pending.reviewed_key().unwrap();
    jam.approve("gate", true);
    assert_eq!(jam.record().nodes[0].summary.as_deref(), Some("project:two words"));

    jam.start_bundle("bundle-a");
    let held = jam.record();
    assert_eq!(held.nodes[0].state, NodeState::Held, "project approval must not carry across to a bundle");
    let pending = held.nodes[0].pending.as_ref().unwrap();
    assert!(pending.command.ends_with(&format!(" {:?} \"two words\"", a.as_os_str())), "{}", pending.command);
    let a_key = pending.reviewed_key().unwrap();
    assert_ne!(a_key, project_key);
    jam.approve("gate", true);
    assert_eq!(jam.record().nodes[0].summary.as_deref(), Some("bundle A:two words"));
    jam.start_bundle("bundle-a");
    let starting = jam.record();
    assert_eq!(starting.nodes[0].state, NodeState::Running);
    jam.reopen();
    jam.settle_programs();
    assert_eq!(jam.record().id, starting.id);
    assert_eq!(jam.record().nodes[0].summary.as_deref(), Some("bundle A:two words"));

    jam.start_bundle("bundle-b");
    let held = jam.record();
    assert_eq!(held.nodes[0].state, NodeState::Held, "bundle A approval must not carry across to bundle B");
    let pending = held.nodes[0].pending.as_ref().unwrap();
    assert!(pending.command.ends_with(&format!(" {:?} \"two words\"", b.as_os_str())), "{}", pending.command);
    let stale = pending.reviewed_key().unwrap();
    assert_ne!(stale, a_key);
    let stale_review = jam.review("gate", true);
    std::fs::remove_file(&b).unwrap();
    assert!(jam.app.action(ROOT, "jamReview", stale_review.clone(), true).is_err());
    let refreshed = jam.record();
    assert_eq!(refreshed.nodes[0].state, NodeState::Held);
    let pending = refreshed.nodes[0].pending.as_ref().unwrap();
    assert_eq!(pending.command, format!("{:?} \"two words\"", project.as_os_str()));
    assert_ne!(pending.reviewed_key().unwrap(), stale);
    assert_ne!(pending.reviewed_key().unwrap(), project_key);
    assert!(jam.app.action(ROOT, "jamReview", stale_review, true).is_err());
    assert_eq!(jam.record().nodes[0].state, NodeState::Held, "a queued stale click must not approve the replacement");
    assert!(!jam.board().approved.iter().any(|key| key == stale || Some(key.as_str()) == pending.reviewed_key()));
    jam.approve("gate", true);
    let dispatched = jam.record();
    assert_eq!(dispatched.nodes[0].summary.as_deref(), Some("project:two words"));
    assert_eq!(dispatched.nodes[0].invocation.as_ref().unwrap().command, pending.command);
}

#[test]
fn graph_apply_does_not_approve_a_bundle_invocation_that_changed_after_review() {
    let jam = Programs::new("ask");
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
    jam.apply_graph(Some(&id), &single("['./check.sh']"), Some(&[reviewed.approval_key().to_owned()]));
    let run = jam.record();
    let [node] = run.nodes.as_slice() else { panic!("expected one program visit") };
    assert_eq!(node.state, NodeState::Held);
    assert_eq!(node.pending.as_ref().unwrap().command, format!("{:?}", cwd.join("./check.sh").as_os_str()));
    assert!(jam.board().approved.is_empty());
}

#[test]
fn folder_jam_programs_run_their_scripts_and_sibling_graphs() {
    let jam = Programs::new("full");
    let cwd = jam.cwd();
    let folder = cwd.join(".omp/jams/ci");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("ci.jam"), "[[node]]\nid = 'check'\nrun = ['check.sh', 'first arg']\noutcomes = ['pass', 'fail']\n\
        [[node]]\nid = 'step'\ngraph = 'step'\n[[edge]]\nfrom = 'check'\non = 'pass'\nto = 'step'\n").unwrap();
    std::fs::write(folder.join("step.jam"), "[interface]\noutcomes = ['done']\n[[node]]\nid = 'inner'\nrun = ['inner.sh']\noutcomes = ['done']\n").unwrap();
    std::fs::write(folder.join("check.sh"), "printf '{\"outcome\":\"pass\",\"summary\":\"%s|%s|%s\"}\\n' \"$JAM_DIR\" \"$1\" \"$PWD\"\n").unwrap();
    std::fs::write(folder.join("inner.sh"), "#!/bin/sh\necho '{\"outcome\":\"done\",\"summary\":\"inner ran\"}'\n").unwrap();
    std::fs::set_permissions(folder.join("inner.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    jam.start_bundle("ci");
    jam.settle_programs();
    let run = jam.record();
    let summary = |path: &str| run.nodes.iter().find(|node| node.path == path).and_then(|node| node.summary.as_deref());
    let folder = omgui_exec::paths::canonicalize(folder).unwrap();
    let cwd = omgui_exec::paths::canonicalize(cwd).unwrap();
    assert_eq!(summary("check").unwrap(), format!("{}|first arg|{}", folder.display(), cwd.display()));
    assert_eq!(summary("step/inner"), Some("inner ran"));
    assert_eq!(run.status, RunStatus::Finished { outcome: Some("done".into()) });
}

#[test]
fn imported_zip_jams_are_listed_and_start() {
    use std::io::Write as _;

    let jam = Programs::new("full");
    let zip_path = jam.cwd().join("shared.zip");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("shared/shared.jam", options).unwrap();
    zip.write_all(b"description = 'From a friend'\n[[node]]\nid = 'hello'\nrun = ['hello.sh']\noutcomes = ['ok']\n").unwrap();
    zip.start_file("shared/hello.sh", options).unwrap();
    zip.write_all(b"echo hello from the folder\n").unwrap();
    zip.finish().unwrap();
    assert_eq!(jam.library(json!({"kind":"import", "zip":zip_path})).unwrap(), "shared");
    let catalog = jam.library(json!({"kind":"catalog"})).unwrap();
    let configs = catalog["configs"].as_array().unwrap();
    let shared = configs.iter().find(|config| config["name"] == "shared").unwrap();
    assert_eq!(shared["description"], "From a friend");
    assert!(jam.library(json!({"kind":"import", "zip":zip_path})).unwrap_err().contains("already exists"));
    jam.start_bundle("shared");
    jam.settle_programs();
    assert_eq!(jam.record().nodes[0].summary.as_deref(), Some("hello from the folder"));
}

#[test]
fn status_lines_reach_the_running_node_and_clear_when_it_exits() {
    use std::io::{BufRead as _, BufReader};

    let jam = Programs::new("ask");
    let script = r#"'''printf '%s\n' '{"status":"build","step":1,"steps":3}' '{"status":"tests","step":2,"steps":3}'; while [ ! -f go ]; do sleep 0.02; done; echo '{"outcome":"pass"}' '''"#;
    jam.apply(&single(script));
    let run = jam.record().id;
    let (request, invocation) = jam.launch();
    let mut child = Programs::command(&invocation).spawn().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    for _ in 0..2 {
        line.clear();
        assert_ne!(stdout.read_line(&mut line).unwrap(), 0);
        jam.app.hook("process", json!({"request":request, "line":line})).unwrap();
    }
    let status = || jam.app.action(ROOT, "status", json!({}), false).unwrap();
    let running = status();
    std::fs::write(jam.cwd().join("go"), "").unwrap();
    assert_eq!(running, json!([{"run":run, "path":"gate", "text":"tests", "progress":[2,3]}]));
    let mut output = child.wait_with_output().unwrap();
    std::io::Read::read_to_end(&mut stdout, &mut output.stdout).unwrap();
    jam.completed(&request, output);
    assert_eq!(status(), json!([]));
    assert_eq!(jam.record().nodes[0].outcome.as_deref(), Some("pass"));
}

fn queued_programs(app: &Fixture) -> usize {
    app.host.borrow().queue.iter().filter(|request| request["program"] == true).count()
}

#[test]
fn pressure_jam_programs_revalidate_permissions_and_share_the_recovery_budget() {
    let jam = Programs::new("full");
    let app = &jam.app;
    let first = "concurrency = 2\n[[node]]\nid = 'first'\nprompt = 'Look around.'\noutcomes = ['ok']\n";
    app.graph(first);
    let run = jam.record().id;
    let source = format!("{first}{}", single("'touch ran'"));
    jam.apply_graph(Some(&run), &source, Some(&[]));
    let output = jam.cwd().join("ran");
    assert_eq!(queued_programs(app), 1);
    assert!(!output.exists());
    jam.permissions("ask");
    assert_eq!(app.admit(true), "launched");
    assert_eq!(app.host.borrow().launches.len(), 1);
    assert_eq!(queued_programs(app), 1);
    assert!(!output.exists());
    assert_eq!(app.admit(true), "done");
    let held = jam.record();
    assert_eq!(held.nodes.iter().find(|node| node.path == "gate").unwrap().state, NodeState::Held);
    assert!(!output.exists());

    app.action(ROOT, "jamReview", jam.review("gate", true), true).unwrap();
    assert_eq!(queued_programs(app), 1);
    app.update(ROOT, actions::JamAction::Pause { run:run.clone() }).unwrap();
    assert_eq!(app.admit(true), "retry");
    assert!(!output.exists());
    app.update(ROOT, actions::JamAction::Cancel { run }).unwrap();
    assert_eq!(queued_programs(app), 0);
    assert!(app.host.borrow().invocations.is_empty());
    assert!(!output.exists());
}

#[test]
fn task_budget_defers_programs_until_their_smaller_reservation_fits() {
    let jam = Programs::new("full");
    let app = &jam.app;
    let source = r#"
[[node]]
id = 'seed'
run = 'cat input'
outcomes = ['pass']
[[node]]
id = 'gate'
after = ['seed']
run = 'echo "$JAM_NODE:$JAM_OUT_SEED_SUMMARY" >> ran'
outcomes = ['pass', 'fail']
"#;
    let summary = "a".repeat(2048);
    std::fs::write(jam.cwd().join("input"), &summary).unwrap();
    jam.apply_graph(None, source, Some(&[]));
    jam.execute();
    let output = jam.cwd().join("ran");
    assert_eq!(app.admit(false), "retry");
    assert_eq!(queued_programs(app), 1);
    let deferred = jam.record();
    assert_eq!(deferred.nodes[1].waiting.as_deref(), Some("host capacity"));
    assert!(!output.exists());
    let edited = source.replace(r#"echo "$JAM_NODE:$JAM_OUT_SEED_SUMMARY" >> ran"#, "touch replacement");
    jam.apply_graph(Some(&deferred.id), &edited, Some(&[]));
    assert_eq!(queued_programs(app), 1);
    jam.execute();
    let run = jam.record();
    assert_eq!(run.nodes[1].state, NodeState::Done);
    assert_eq!(std::fs::read_to_string(output).unwrap(), format!("gate:{summary}\n"));
    assert!(!jam.cwd().join("replacement").exists());
    assert!(run.nodes[1].waiting.is_none());
}
