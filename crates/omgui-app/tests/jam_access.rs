mod common;

use std::{path::Path, sync::Arc, time::Duration};

use common::{application, until};
use omgui_app::{Application, delegation::{OrchestrationEvent, delegations, git}, jam::DoneArgs};
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{Adapter, Answer, Capabilities, SessionConfig};
use omgui_core::{Draft, ElementKind, NodeId, PatchSink, TurnStatus, attr};
use omgui_harness::testing::ScriptedAdapter;
use omgui_jam::{USER, board::Boards, graph::NodeKind, run::{FaultKind, NodeState, Run, Source}};
use omgui_settings::app::ApprovalPreference;
use tokio::sync::broadcast::{self, error::RecvError};

const ROOT: &str = "lead";
const FULL: &str = "[[node]]\nid = 'worker'\nprompt = 'Run the check.'\noutcomes = ['ok']\naccess = 'full'\n";

struct Fixture {
    app: Application,
    harness: ScriptedAdapter,
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let harness = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build())
            .with_delegation_access(&AccessLevel::ALL).with_question();
        let app = Self::open(dir.path(), &harness);
        Self { app, harness, dir }
    }

    fn open(dir: &Path, harness: &ScriptedAdapter) -> Application {
        let app = application(dir);
        app.use_orchestration_boards(Boards::open(&dir.join("boards")).unwrap(), dir.join("home"));
        let adapter: Arc<dyn Adapter> = Arc::new(harness.clone());
        app.register_adapter(adapter.clone(), &["always-ask", "write", "yolo"]);
        app.set_delegation_target(&adapter, "omp", true, Some(dir.join("no-omp")));
        app
    }

    async fn reopen(&mut self) {
        self.app.shutdown().await.unwrap();
        self.app = Self::open(self.dir.path(), &self.harness);
        assert!(self.app.library().live(ROOT).is_none());
    }

    async fn lead(&self, approval: Option<&str>, board: &str) {
        if let Some(mode) = approval { set_approval(&self.app, mode, "initial-selection"); }
        self.start_lead("omp", self.dir.path(), None, board).await;
    }

    async fn start_lead(&self, harness: &str, cwd: &Path, project: Option<&str>, board: &str) {
        self.app.start(harness, SessionConfig {
            session_id: ROOT.into(), cwd: cwd.into(), project: project.map(str::to_owned), ..Default::default()
        }).await.unwrap();
        self.boards().create(ROOT, "lead", board).unwrap();
    }

    fn boards(&self) -> Boards { self.app.orchestration_boards().unwrap() }

    fn record(&self) -> Run {
        let board = self.boards().load(ROOT).unwrap();
        self.app.jam_run(ROOT, &board.runs.last().unwrap().id).unwrap()
    }

    fn apply(&self, source: &str) {
        self.app.apply_jam_graph(ROOT, None, source, false, None).unwrap();
    }

    async fn child(&self, path: &str, previous: Option<&str>) -> String {
        until(|| {
            let id = self.record().nodes.into_iter().find(|node| node.path == path)?.session?;
            (Some(id.as_str()) != previous && decision(&self.app, &id).is_some()).then_some(id)
        }).await
    }

    fn project_file(&self, name: &str, text: &str) {
        let file = name.split('/').fold(self.dir.path().join(".omp"), |path, part| path.join(part));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
}

fn set_approval(app: &Application, mode: &str, selection: &str) {
    app.config().edit(|config| config.harness.approval_modes.insert("omp".into(),
        ApprovalPreference { mode: mode.into(), selection: selection.into() })).unwrap();
}

fn decision(app: &Application, child: &str) -> Option<NodeId> {
    app.binding(child)?;
    let dom = app.snapshot(child).ok()?;
    let turn = dom.children_of_kind(dom.root()?.id, ElementKind::Turn).next()?;
    if turn.str_attr(attr::STATUS) != Some(TurnStatus::Waiting.as_str()) { return None; }
    dom.children_of_kind(turn.id, ElementKind::Decision).next().map(|decision| decision.id)
}

async fn finish(app: &Application, child: &str, outcome: &str, summary: &str) {
    app.report_jam_outcome(child, DoneArgs { outcome: outcome.into(), summary: summary.into(), items: None }).unwrap();
    let decision = decision(app, child).expect("an open scripted question");
    app.answer(child, decision, Answer { values: vec!["Red".into()], by: USER.into(), ..Default::default() }).await.unwrap();
}

async fn assert_denied(test: &Fixture, mut notices: broadcast::Receiver<OrchestrationEvent>) {
    let run = until(|| {
        let run = test.record();
        (run.nodes[0].session.is_some() || run.nodes[0].state == NodeState::Faulted).then_some(run)
    }).await;
    assert_eq!(run.nodes[0].state, NodeState::Faulted);
    assert_eq!(run.incidents[0].kind, FaultKind::LaunchRefused);
    assert!(run.incidents[0].detail.contains("access_escalation_denied"));
    assert!(run.nodes[0].session.is_none());
    assert!(test.boards().load(ROOT).unwrap().by_label("worker").is_none());
    let lead = test.app.snapshot(ROOT).unwrap();
    assert!(delegations(&lead).all(|job| job.str_attr(attr::TITLE) != Some("worker")));
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            match notices.recv().await {
                Ok(OrchestrationEvent::Notice(text)) if text.contains("access_escalation_denied") => break,
                Ok(_) | Err(RecvError::Lagged(_)) => {},
                Err(RecvError::Closed) => panic!("the orchestration event channel closed"),
            }
        }
    }).await.expect("the application reports access_escalation_denied");
}

#[tokio::test]
async fn explicit_access_reaches_the_worker_adapter_but_omission_stays_read_only() {
    let test = Fixture::new();
    test.lead(Some("yolo"), "full").await;
    test.apply(&(FULL.to_owned() + "\n[[node]]\nid = 'observer'\nprompt = 'Observe.'\noutcomes = ['ok']\n"));
    let worker = test.child("worker", None).await;
    let observer = test.child("observer", None).await;
    let seen = test.harness.seen();
    let access = |id: &str| seen.configs.iter().find(|config| config.session_id == id).unwrap().delegated_access;
    assert_eq!(seen.configs.iter().find(|config| config.session_id == ROOT).unwrap().approval_mode.as_deref(), Some("yolo"));
    assert_eq!(access(&worker), Some(AccessLevel::Full));
    assert_eq!(access(&observer), Some(AccessLevel::ReadOnly));
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn board_and_lead_both_cap_access_before_enrollment_or_launch() {
    for (approval, board, requested, restriction) in [
        (Some("yolo"), "ask", "edits", None),
        (Some("yolo"), "tools", "full", None),
        (Some("write"), "full", "full", None),
        (None, "full", "full", None),
        (Some("yolo"), "full", "ask", Some((attr::MODE, "plan"))),
        (Some("yolo"), "full", "ask", Some((attr::DELEGATED_ACCESS, "read-only"))),
    ] {
        let test = Fixture::new();
        test.lead(approval, board).await;
        if let Some((name, value)) = restriction {
            let writer = test.app.library().live(ROOT).unwrap().writer;
            let node = writer.with_dom(|dom| dom.root().unwrap().id);
            writer.commit(Draft::set(node, name, value)).unwrap();
        }
        let notices = test.app.subscribe_orchestration();
        test.apply(&FULL.replace("access = 'full'", &format!("access = '{requested}'")));
        assert_denied(&test, notices).await;
        assert!(test.harness.seen().configs.iter().all(|config| config.session_id == ROOT));
        test.app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn configured_upgrade_does_not_elevate_the_live_lead() {
    let test = Fixture::new();
    test.lead(None, "full").await;
    set_approval(&test.app, "yolo", "new-selection");
    let notices = test.app.subscribe_orchestration();
    test.apply(FULL);
    assert_denied(&test, notices).await;
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn ask_board_launches_worker_with_explicit_ask_policy() {
    let test = Fixture::new();
    test.lead(Some("yolo"), "ask").await;
    test.apply(&FULL.replace("access = 'full'", "access = 'ask'"));
    let worker = test.child("worker", None).await;
    let seen = test.harness.seen();
    let config = seen.configs.iter().find(|config| config.session_id == worker).unwrap();
    // The native OMP fixture exercises the prompt policy itself; ScriptedAdapter only records the launch.
    assert_eq!(config.delegated_access, Some(AccessLevel::Ask));
    assert!(config.approval_mode.is_none());
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn disk_only_restart_rechecks_board_and_configured_lead_authority() {
    for (board, remove_preference) in [("full", false), ("tools", false), ("full", true)] {
        let mut test = Fixture::new();
        test.lead(Some("yolo"), "full").await;
        test.apply(FULL);
        let old = test.child("worker", None).await;
        test.boards().set_permissions(ROOT, board).unwrap();
        if remove_preference {
            test.app.config().edit(|config| config.harness.approval_modes.remove("omp")).unwrap();
        }
        test.reopen().await;
        test.app.start_orchestration();
        if board == "full" && !remove_preference {
            let new = test.child("worker", Some(&old)).await;
            let seen = test.harness.seen();
            assert_eq!(seen.configs.iter().find(|config| config.session_id == new).unwrap().delegated_access, Some(AccessLevel::Full));
        } else {
            let run = until(|| {
                let run = test.record();
                (run.nodes[0].state == NodeState::Faulted).then_some(run)
            }).await;
            assert_eq!(run.incidents[0].kind, FaultKind::LaunchRefused);
            assert!(run.nodes[0].session.is_none());
            let board = test.boards().load(ROOT).unwrap();
            assert!(board.members.iter().all(|member| member.id == old || member.id == ROOT || member.id == USER));
            let lead = test.app.snapshot(ROOT).unwrap();
            assert!(delegations(&lead).all(|job| job.str_attr(attr::SESSION) == Some(old.as_str())));
            assert!(!test.harness.seen().configs.iter().any(|config| config.session_id != ROOT && config.session_id != old));
        }
        test.app.shutdown().await.unwrap();
    }
}

fn commit_example(repo: &Path, example: &str) {
    std::fs::write(repo.join(example), "committed").unwrap();
    git(repo, &["add", "--", example], None).unwrap();
    git(repo, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "core.hooksPath=", "commit", "--no-gpg-sign", "-m", "initial"], None).unwrap();
}

#[tokio::test]
async fn writable_worktree_launch_preserves_the_lead_checkout() {
    let mut test = Fixture::new();
    let repo = test.dir.path().join("repo");
    let subdir = repo.join("nested");
    std::fs::create_dir_all(&subdir).unwrap();
    git(&repo, &["init", "--template="], None).unwrap();
    commit_example(&repo, "nested/example");
    std::fs::write(subdir.join("example"), "lead's changes").unwrap();
    test.app.config().edit(|config| config.projects.entry("worktree-policy".into())
        .or_default().disabled_tools.insert("web_search".into())).unwrap();
    set_approval(&test.app, "yolo", "initial-selection");
    test.start_lead("omp", &subdir, Some("worktree-policy"), "tools").await;
    test.apply(&(FULL.replace("access = 'full'", "access = 'edits'") + "isolation = 'worktree'\n"));
    let worker = test.child("worker", None).await;
    let seen = test.harness.seen();
    let config = seen.configs.iter().find(|config| config.session_id == worker).unwrap();
    let checkout = omgui_util::fs::canonicalize(&test.app.data_dir().join("delegations").join(&worker)).unwrap();
    assert_eq!(config.delegated_access, Some(AccessLevel::Edits));
    assert_eq!(omgui_util::fs::canonicalize(&config.cwd).unwrap(), checkout.join("nested"));
    assert_eq!(config.delegation_source_cwd.as_deref(), Some(subdir.as_path()));
    assert!(config.disabled_tools.iter().any(|tool| tool == "web_search"));
    let lead = seen.configs.iter().find(|config| config.session_id == ROOT).unwrap();
    assert!(lead.disabled_tools.iter().any(|tool| tool == "web_search"));
    assert_eq!(std::fs::read_to_string(config.cwd.join("example")).unwrap(), "committed");
    // An index update in the worker checkout must not touch the lead's index or working file.
    std::fs::write(config.cwd.join("example"), "worker change").unwrap();
    git(&config.cwd, &["add", "--", "example"], None).unwrap();
    assert_eq!(git(&config.cwd, &["show", ":nested/example"], None).unwrap(), "worker change");
    assert_eq!(git(&subdir, &["show", ":nested/example"], None).unwrap(), "committed");
    assert_eq!(std::fs::read_to_string(subdir.join("example")).unwrap(), "lead's changes");
    assert_eq!(test.app.snapshot(ROOT).unwrap().root().unwrap().str_attr(attr::CWD), subdir.to_str());

    // Resume the worker while its lead is closed: provenance must come from the stored journal.
    test.reopen().await;
    test.app.resume(&worker, SessionConfig::default()).await.unwrap();
    let seen = test.harness.seen();
    let resumed = seen.configs.iter().rfind(|config| config.session_id == worker).unwrap();
    assert_eq!(resumed.delegated_access, Some(AccessLevel::Edits));
    assert_eq!(omgui_util::fs::canonicalize(&resumed.cwd).unwrap(), checkout.join("nested"));
    assert_eq!(resumed.delegation_source_cwd.as_deref(), Some(subdir.as_path()));
    assert!(resumed.disabled_tools.iter().any(|tool| tool == "web_search"));
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn agent_node_rejects_blank_rendered_cwd_before_starting_worker() {
    const WHITESPACE: &str = "   ";
    for (kind, checkout) in [("optional", None), ("required", Some("")), ("required", Some(WHITESPACE))] {
        let test = Fixture::new();
        let repo = test.dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "--template="], None).unwrap();
        #[cfg(unix)]
        if checkout == Some(WHITESPACE) { std::fs::create_dir(repo.join(WHITESPACE)).unwrap(); }
        set_approval(&test.app, "yolo", "initial-selection");
        test.start_lead("omp", &repo, None, "tools").await;
        let source = format!(
            "args = {{ checkout = '{kind}' }}\n[[node]]\nid = 'worker'\nprompt = 'Fix it.'\noutcomes = ['ok']\naccess = 'edits'\ncwd = '{{{{args.checkout}}}}'\n"
        );
        let args = checkout.into_iter().map(|dir| ("checkout".into(), dir.into())).collect();
        test.app.start_jam_source(ROOT, &source, None, args, false, false).unwrap();
        let state = until(|| {
            let run = test.record();
            let node = &run.nodes[0];
            (node.state == NodeState::Faulted || node.session.as_deref().is_some_and(|id| test.app.binding(id).is_some()))
                .then(|| node.state.clone())
        }).await;
        assert!(test.harness.seen().configs.iter().all(|config| config.session_id == ROOT), "worker started for {checkout:?}");
        assert_eq!(state, NodeState::Faulted, "{checkout:?}");
        test.app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn agent_node_cwd_starts_in_an_existing_checkout_of_the_lead_repository() {
    let test = Fixture::new();
    let (repo, other) = (test.dir.path().join("repo"), test.dir.path().join("other"));
    for dir in [&repo, &other] {
        std::fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "--template="], None).unwrap();
    }
    commit_example(&repo, "example");
    let checkout = repo.join(".claude/worktrees/issue-7");
    git(&repo, &["worktree", "add", "-q", "-b", "issue-7", "--"], Some(&checkout)).unwrap();
    std::fs::create_dir(repo.join(".claude/worktrees/issue-8")).unwrap();
    set_approval(&test.app, "yolo", "initial-selection");
    test.start_lead("omp", &repo, None, "tools").await;
    let node = |id: &str, cwd: &str| format!("[[node]]\nid = '{id}'\nprompt = 'Fix it.'\noutcomes = ['ok']\naccess = 'edits'\ncwd = '{cwd}'\n\n");
    let rejected = [("stray", "../other"), ("stale", ".claude/worktrees/issue-8"), ("metadata", ".git")];
    let source = [("worker", ".claude/worktrees/issue-7"), ("local", ".")].into_iter()
        .chain(rejected).map(|(id, cwd)| node(id, cwd)).collect::<String>();
    test.apply(&source);
    let worker = test.child("worker", None).await;
    let local = test.child("local", None).await;
    let seen = test.harness.seen();
    let config = seen.configs.iter().find(|config| config.session_id == worker).unwrap();
    assert_eq!(config.cwd, omgui_util::fs::canonicalize(&checkout).unwrap());
    assert_eq!(config.delegation_source_cwd.as_deref(), Some(repo.as_path()));
    let config = seen.configs.iter().find(|config| config.session_id == local).unwrap();
    assert_eq!(config.cwd, omgui_util::fs::canonicalize(&repo).unwrap());
    assert_eq!(test.app.snapshot(ROOT).unwrap().root().unwrap().str_attr(attr::CWD), repo.to_str());
    let run = until(|| {
        let run = test.record();
        rejected.iter().all(|(id, _)| {
            let node = run.nodes.iter().find(|node| node.path == *id).unwrap();
            node.state == NodeState::Faulted || node.session.as_deref().is_some_and(|id| test.app.binding(id).is_some())
        }).then_some(run)
    }).await;
    for (id, cwd) in rejected {
        let node = run.nodes.iter().find(|node| node.path == id).unwrap();
        assert_eq!(node.state, NodeState::Faulted, "{id} started in {cwd}");
        assert!(run.incidents.iter().any(|incident| incident.path == id && incident.kind == FaultKind::LaunchRefused));
    }
    assert!(test.harness.seen().configs.iter().all(|config| {
        [ROOT, worker.as_str(), local.as_str()].contains(&config.session_id.as_str())
    }), "a rejected node reached the harness adapter");
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn non_omp_lead_does_not_supply_native_read_provenance() {
    let test = Fixture::new();
    let claude = ScriptedAdapter::new("claude").capabilities(Capabilities::builder().host_tools().build());
    test.app.register_adapter(Arc::new(claude), &[]);
    test.start_lead("claude", test.dir.path(), None, "ask").await;
    test.apply(&FULL.replace("access = 'full'", "access = 'read-only'"));
    let worker = test.child("worker", None).await;
    let seen = test.harness.seen();
    let config = seen.configs.iter().find(|config| config.session_id == worker).unwrap();
    assert!(config.delegation_source_cwd.is_none());
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn folder_jam_agents_come_from_its_agents_folder() {
    let test = Fixture::new();
    test.lead(Some("yolo"), "tools").await;
    test.project_file("jams/fix/fix.jam", "[[node]]\nid = 'worker'\nagent = 'fixer'\nprompt = 'Fix the build.'\noutcomes = ['ok']\n");
    test.project_file("jams/fix/agents/fixer.md", "---\nname: fixer\n---\nBundled fixer instructions.\n");
    test.app.start_jam_config(ROOT, "fix", Default::default(), false).unwrap();
    test.child("worker", None).await;
    assert!(test.harness.seen().prompts.iter().any(|prompt| prompt.contains("Bundled fixer instructions.") && prompt.contains("Fix the build.")));
    test.app.shutdown().await.unwrap();
}

const CHILD: &str = r#"
[interface]
outcomes = ['ok']
[[node]]
id = 'review'
agent = 'test-folder-scope-reviewer'
prompt = 'Review the nested graph.'
outcomes = ['ok']
"#;

const PARENT: &str = r#"
[[node]]
id = 'nested'
graph = 'component'
"#;

fn save_jams(test: &Fixture, parent: &str) {
    test.project_file("jams/pipeline/pipeline.jam", parent);
    test.project_file("jams/component/component.jam", CHILD);
}

fn bundle_agent(test: &Fixture, dir: &str, model: &str, effort: &str, body: &str) {
    test.project_file(&format!("{dir}/agents/test-folder-scope-reviewer.md"), &format!(
        "---\nname: test-folder-scope-reviewer\nmodel: {model}\nthinkingLevel: {effort}\n---\n{body}\n"
    ));
}

#[tokio::test]
async fn nested_jam_launches_an_agent_defined_only_by_the_child() {
    let test = Fixture::new();
    test.lead(None, "ask").await;
    save_jams(&test, PARENT);
    bundle_agent(&test, "jams/component", "test/component", "high", "Component-only instructions.");
    test.app.start_jam_config(ROOT, "pipeline", Default::default(), false).unwrap();
    test.child("nested/review", None).await;
    assert!(test.harness.seen().prompts.iter().any(|prompt| {
        prompt.starts_with("Component-only instructions.\n\nReview the nested graph.")
    }));

    let run = test.record();
    let edited = format!("description = 'Revised pipeline'\n{PARENT}");
    assert!(test.app.validate_jam_graph(ROOT, &run, &edited).is_empty());
    test.app.apply_jam_graph(ROOT, Some(&run.id), &edited, false, None).unwrap();
    assert_eq!(test.record().loaded.top().description, "Revised pipeline");
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn nested_jam_collision_uses_each_owning_folder_before_and_after_restore() {
    let mut test = Fixture::new();
    test.lead(None, "ask").await;
    let parent = format!("{PARENT}\n[[node]]\nid = 'review'\nagent = 'test-folder-scope-reviewer'\nprompt = 'Review the top graph.'\noutcomes = ['ok']\n");
    save_jams(&test, &parent);
    bundle_agent(&test, ".", "test/project", "low", "Project instructions.");
    bundle_agent(&test, "jams/pipeline", "test/pipeline", "medium", "Pipeline instructions.");
    bundle_agent(&test, "jams/component", "test/component", "high", "Component instructions.");
    test.app.start_jam_config(ROOT, "pipeline", Default::default(), false).unwrap();
    let mut previous = [None::<String>, None];
    for launch in 1..=2 {
        for (previous, (path, model, effort, prompt)) in previous.iter_mut().zip([
            ("review", "test/pipeline", "medium", "Pipeline instructions.\n\nReview the top graph."),
            ("nested/review", "test/component", "high", "Component instructions.\n\nReview the nested graph."),
        ]) {
            let worker = test.child(path, previous.as_deref()).await;
            let run = test.record();
            let row = run.nodes.iter().find(|row| row.path == path).unwrap();
            let graph = run.scope_graph(&row.instance).unwrap();
            let node = graph.nodes.iter().find(|node| node.id == row.node).unwrap();
            let NodeKind::Agent(agent) = &node.kind else { panic!("expected an agent node") };
            assert_eq!(run.effective_model(graph, agent, None), Some((model, Source::Agent)));
            assert_eq!(run.effective_effort(graph, agent, None), Some((effort, Source::Agent)));

            let seen = test.harness.seen();
            let config = seen.configs.iter().find(|config| config.session_id == worker).unwrap();
            assert_eq!(config.model.as_deref(), Some(model));
            assert_eq!(config.effort.as_deref(), Some(effort));
            assert_eq!(seen.prompts.iter().filter(|text| text.starts_with(prompt)).count(), launch);
            *previous = Some(worker);
        }
        if launch == 1 {
            test.reopen().await;
            test.app.start_orchestration();
        }
    }
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn retained_worker_restart_keeps_original_bundle_role() {
    let mut test = Fixture::new();
    test.lead(None, "ask").await;
    let parent = |bundle| PARENT.replace("component", bundle);
    test.project_file("jams/pipeline/pipeline.jam", &parent("a"));
    for (bundle, model, effort, body, prompt) in [
        ("a", "test/a", "high", "Bundle A instructions.", "Review bundle A."),
        ("b", "test/b", "low", "Bundle B instructions.", "Review bundle B."),
    ] {
        let source = format!(r#"
[interface]
outcomes = ['ok']
[[node]]
id = 'prepare'
prompt = 'Prepare the review.'
outcomes = ['ready']
[[node]]
id = 'review'
agent = 'test-folder-scope-reviewer'
prompt = '{prompt}'
outcomes = ['ok']
[[edge]]
from = 'prepare'
on = 'ready'
to = 'review'
[[edge]]
from = 'review'
on = 'ok'
to = 'review'
max_visits = 1
"#);
        let dir = format!("jams/{bundle}");
        test.project_file(&format!("{dir}/{bundle}.jam"), &source);
        bundle_agent(&test, &dir, model, effort, body);
    }
    test.app.start_jam_config(ROOT, "pipeline", Default::default(), false).unwrap();
    let prepare = test.child("nested/prepare", None).await;
    finish(&test.app, &prepare, "ready", "Ready for review.").await;
    let path = "nested/review";
    let previous = test.child(path, None).await;
    let run = test.record();
    let row = |run: &Run| run.nodes.iter().position(|row| row.path == path).unwrap();
    let original = &run.nodes[row(&run)];
    test.app.apply_jam_graph(ROOT, Some(&run.id), &parent("b"), false, None).unwrap();
    let edited = test.record();
    assert_eq!(&edited.nodes[row(&edited)], original);
    assert_eq!(original.state, NodeState::Running);
    assert_eq!(original.session.as_deref(), Some(previous.as_str()));

    test.reopen().await;
    test.app.start_orchestration();
    let worker = test.child(path, Some(&previous)).await;
    let restored = test.record();
    let retained = &restored.nodes[row(&restored)];
    assert_eq!(retained.visits, original.visits);
    let seen = test.harness.seen();
    let config = seen.configs.iter().find(|config| config.session_id == worker).unwrap();
    assert_eq!(config.model.as_deref(), Some("test/a"));
    assert_eq!(config.effort.as_deref(), Some("high"));
    assert_eq!(seen.prompts.iter().filter(|prompt| prompt.starts_with("Bundle A instructions.\n\nReview bundle A.")).count(), 2);

    finish(&test.app, &worker, "ok", "Reviewed.").await;
    let worker = test.child("nested/review@2", None).await;
    let seen = test.harness.seen();
    let config = seen.configs.iter().find(|config| config.session_id == worker).unwrap();
    assert_eq!(config.model.as_deref(), Some("test/b"));
    assert_eq!(config.effort.as_deref(), Some("low"));
    assert!(seen.prompts.iter().any(|prompt| prompt.starts_with("Bundle B instructions.\n\nReview bundle B.")));
    test.app.shutdown().await.unwrap();
}
