use std::{path::Path, sync::Arc, time::Duration};

use omgui_bus_api::NodeKey;
use omgui_tools_api::CallCtx;
use serde_json::json;
use omgui_app::{Application, delegation::{OrchestrationEvent, delegations, git}};
use omgui_base_api::delegation::AccessLevel;
use omgui_harness_runtime::{Adapter, SessionConfig};
use omgui_harness_api::{Answer, Capabilities, Prompt};
use omgui_core_api::{Draft, ElementKind, PatchSink, TurnStatus, attr};
use omgui_core_api::{DecisionKind, DecisionStatus, NodeId};
use omgui_jam::run::{Resolution, RunStatus};
use omgui_harness::testing::ScriptedAdapter;
use omgui_jam::{USER, board::Boards, run::{FaultKind, NodeState, Run, RunStore}, settings::JamOverrides};
use omgui_settings::app::{ApprovalPreference, SessionHook};
use tokio::sync::broadcast::{self, error::RecvError};

async fn until<T>(mut condition: impl FnMut() -> Option<T>) -> T {
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            if let Some(value) = condition() { return value; }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await.expect("the orchestrated action settles")
}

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
        let app = Application::open_local(dir.into(), NodeKey([1; 32]), "test-node".into()).unwrap();
        app.config().edit(|config| {
            for name in ["omp", "claude"] { config.set_session_hook(name, SessionHook::Advisor, false); }
        }).unwrap();
        let adapter: Arc<dyn Adapter> = Arc::new(harness.clone());
        app.register_adapter(adapter.clone(), &["always-ask", "write", "yolo"]);
        app.set_delegation_target(&adapter, "omp", true, Some(dir.join("no-omp")));
        crate::install_extensions(&app).unwrap();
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

    fn boards(&self) -> Boards { Boards::open(self.app.data_dir().join("extensions/jam/boards")).unwrap() }

    fn record(&self) -> Run {
        let board = self.boards().load(ROOT).unwrap();
        RunStore::open(self.app.data_dir().join("extensions/jam/runs")).unwrap()
            .load(ROOT, &board.runs.last().unwrap().id).unwrap()
    }

    fn apply(&self, source: &str) {
        self.app.extension_action("jam", "jam".into(), "jamLibrary".into(), json!({
            "session":ROOT, "request":{"kind":"apply", "source":source}
        }), true).unwrap();
    }

    fn control(&self, run: &str, kind: &str) {
        self.app.extension_action("jam", "jam".into(), "action".into(), json!({
            "session": ROOT, "action": {"kind": kind, "run": run}
        }), false).unwrap();
    }

    async fn result(&self, text: &str) {
        let boards = self.boards();
        until(|| boards.load(ROOT).ok()?.posts.iter().any(|post| post.content.starts_with(text)).then_some(())).await;
    }

    fn invoke(&self, text: &str) {
        self.app.prepare_orchestrated_prompt(ROOT, &mut Prompt { text:text.into(), by:USER.into(), ..Default::default() });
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
    let tool = app.interop_tools().into_iter().find(|tool| tool.name == "jam_done").unwrap();
    let caller = CallCtx { session_id: child.into(), ..Default::default() };
    let result = (tool.run)(caller, json!({"outcome":outcome,"summary":summary,"items":[]})).await.unwrap();
    assert!(!result.is_error, "{}", result.joined_text());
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
    let checkout = omgui_exec::paths::canonicalize(test.app.data_dir().join("delegations").join(&worker)).unwrap();
    assert_eq!(config.delegated_access, Some(AccessLevel::Edits));
    assert_eq!(omgui_exec::paths::canonicalize(&config.cwd).unwrap(), checkout.join("nested"));
    assert_eq!(config.delegation_source_cwd.as_deref(), Some(subdir.as_path()));
    assert!(config.disabled_tools.iter().any(|tool| tool == "web_search"));
    let lead = seen.configs.iter().find(|config| config.session_id == ROOT).unwrap();
    assert!(lead.disabled_tools.iter().any(|tool| tool == "web_search"));
    assert_eq!(std::fs::read_to_string(config.cwd.join("example")).unwrap(), "committed");
    std::fs::write(config.cwd.join("example"), "worker change").unwrap();
    git(&config.cwd, &["add", "--", "example"], None).unwrap();
    assert_eq!(git(&config.cwd, &["show", ":nested/example"], None).unwrap(), "worker change");
    assert_eq!(git(&subdir, &["show", ":nested/example"], None).unwrap(), "committed");
    assert_eq!(std::fs::read_to_string(subdir.join("example")).unwrap(), "lead's changes");
    assert_eq!(test.app.snapshot(ROOT).unwrap().root().unwrap().str_attr(attr::CWD), subdir.to_str());

    test.reopen().await;
    test.app.resume(&worker, SessionConfig::default()).await.unwrap();
    let seen = test.harness.seen();
    let resumed = seen.configs.iter().rfind(|config| config.session_id == worker).unwrap();
    assert_eq!(resumed.delegated_access, Some(AccessLevel::Edits));
    assert_eq!(omgui_exec::paths::canonicalize(&resumed.cwd).unwrap(), checkout.join("nested"));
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
        let jams = repo.join(".omp/jams");
        std::fs::create_dir_all(&jams).unwrap();
        std::fs::write(jams.join("blank.toml"), source).unwrap();
        let command = checkout.map_or_else(|| "jammin blank".to_owned(), |dir| format!("jammin blank checkout='{dir}'"));
        test.invoke(&command);
        let state = until(|| {
            let run = test.record();
            let node = &run.nodes[0];
            (node.state == NodeState::Faulted || node.session.as_deref().is_some_and(|id| test.app.binding(id).is_some()))
                .then_some(node.state)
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
    assert_eq!(config.cwd, omgui_exec::paths::canonicalize(&checkout).unwrap());
    assert_eq!(config.delegation_source_cwd.as_deref(), Some(repo.as_path()));
    let config = seen.configs.iter().find(|config| config.session_id == local).unwrap();
    assert_eq!(config.cwd, omgui_exec::paths::canonicalize(&repo).unwrap());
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
async fn invocation_starts_a_read_only_child_with_the_agent_and_board_prompt() {
    let test = Fixture::new();
    test.lead(None, "ask").await;
    test.project_file("agents/planner.md", "---\nname: planner\ndescription: Plans verification\nmodel: [test/planner, test/fallback]\nthinkingLevel: medium\n---\nDraft the verification checklist.");
    test.project_file("jams/check.toml", r#"
args = { block = 'required' }
[[node]]
id = 'plan'
agent = 'planner'
prompt = 'Plan checks for {{args.block}}.'
outcomes = ['ready', 'blocked']
"#);
    test.invoke("jammin");
    let boards = test.boards();
    boards.set_settings(ROOT, &JamOverrides {
        first_prompt_titles: Some(1), model: Some("test/jam".into()), effort: Some("high".into()), ..Default::default()
    }).unwrap();
    boards.post(ROOT, USER, None, "Earlier check", "Old checklist").unwrap();
    boards.post(ROOT, USER, None, "Acceptance notes", "Private details not in the opening prompt").unwrap();
    test.invoke("jammin check block=uart");
    let child = test.child("plan", None).await;
    let seen = test.harness.seen();
    let config = seen.configs.iter().find(|config| config.session_id == child).unwrap();
    assert_eq!(config.delegated_access, Some(AccessLevel::ReadOnly));
    assert_eq!(config.model.as_deref(), Some("test/planner"));
    assert_eq!(config.effort.as_deref(), Some("medium"));
    let run = test.record();
    assert_eq!(run.agent_models["planner"], "test/planner");
    assert_eq!(run.agent_efforts["planner"], "medium");
    assert_eq!(run.nodes[0].model.as_deref(), Some("test/planner"));
    assert_eq!(run.nodes[0].effort.as_deref(), Some("medium"));
    assert!(config.host_tools.iter().any(|tool| tool.name == "jam_done" && tool.read_only));
    let prompt = seen.prompts.iter().find(|prompt| prompt.starts_with("Draft the verification checklist.")).unwrap();
    assert!(prompt.contains("Plan checks for uart."));
    assert!(prompt.contains("jam_done with outcome one of [ready, blocked]"));
    assert!(prompt.contains("Skim with board_titles"));
    assert!(prompt.contains("Acceptance notes"));
    assert!(!prompt.contains("Earlier check"));
    assert!(!prompt.contains("Private details not in the opening prompt"));

    let dom = test.app.snapshot(ROOT).unwrap();
    let job = dom.children_of_kind(dom.root().unwrap().id, ElementKind::Job)
        .find(|job| job.str_attr(attr::SESSION) == Some(child.as_str())).unwrap();
    assert_eq!(job.str_attr(attr::KIND), Some("subagent"));
    assert_eq!(job.str_attr(attr::HARNESS), Some("omp"));
    assert_eq!(job.str_attr(attr::TITLE), Some("plan"));
    let child_dom = test.app.snapshot(&child).unwrap();
    let session = child_dom.root().unwrap();
    assert_eq!(session.str_attr(attr::PARENT_SESSION), Some(ROOT));
    assert_eq!(session.int_attr(attr::PARENT_CALL), i64::try_from(job.id.0).ok());
    test.app.shutdown().await.unwrap();
}

const CHAIN: &str = r#"
[[node]]
id = 'first'
prompt = 'First step.'
outcomes = ['ok']
[[node]]
id = 'next'
prompt = 'Next step.'
outcomes = ['ok']
[[edge]]
from = 'first'
on = 'ok'
to = 'next'
"#;

const INCIDENT_GRAPH: &str = "[[node]]\nid = 'worker'\nprompt = 'Check the result.'\noutcomes = ['pass']\n";

fn waiting_incident_card(app: &Application, request: &str) -> Option<NodeId> {
    let dom = app.snapshot(ROOT).ok()?;
    let mut waiting = dom.iter().filter(|node| node.kind == ElementKind::Decision
        && node.str_attr(attr::STATUS) == Some(DecisionStatus::Waiting.as_str())
        && node.str_attr(attr::REQUEST_ID).is_some_and(|id| id.starts_with("jam-incident:")));
    let card = waiting.next()?;
    assert!(waiting.next().is_none(), "only one incident is open");
    assert_eq!(card.str_attr(attr::KIND), Some(DecisionKind::Question.into()));
    assert_eq!(card.str_attr(attr::REQUEST_ID), Some(request));
    Some(card.id)
}

async fn close_incident_worker(test: &Fixture, worker: &str, id: u32) -> (String, NodeId) {
    let run = test.record().id;
    let request = format!("jam-incident:{run}:{id}");
    test.app.close(worker, false).await.unwrap();
    let card = until(|| waiting_incident_card(&test.app, &request)).await;
    (run, card)
}

#[tokio::test]
async fn dead_worker_raises_an_incident() {
    let test = Fixture::new();
    test.lead(None, "ask").await;
    test.project_file("jams/incident.toml", INCIDENT_GRAPH);
    test.invoke("jammin incident");
    let worker = test.child("worker", None).await;
    let (id, card) = close_incident_worker(&test, &worker, 1).await;
    let run = test.record();
    assert_eq!(run.nodes[0].state, NodeState::Faulted);
    assert_eq!(run.incidents[0].kind, FaultKind::Exited);
    assert_eq!(run.incidents[0].session.as_deref(), Some(worker.as_str()));
    assert_eq!(test.boards().load(ROOT).unwrap().live_run().unwrap().status, "running");

    let wake = format!("Jam incident {id}#1:");
    until(|| test.harness.seen().prompts.iter().any(|prompt| prompt.starts_with(&wake)).then_some(())).await;
    until(|| {
        let dom = test.app.snapshot(ROOT).ok()?;
        dom.iter().any(|node| node.is_user_message() && node.text.starts_with(&wake)
            && node.str_attr(attr::BY) == Some("jam")).then_some(())
    }).await;

    for labels in [&["something else"][..], &[], &["Retry", "Skip as pass"], &["Skip as failed"]] {
        let answer = Answer { values: labels.iter().map(|label| (*label).to_owned()).collect(), by: USER.into(), ..Default::default() };
        let error = test.app.answer(ROOT, card, answer).await.unwrap_err();
        assert!(error.to_string().contains("Choose one of the incident options"), "{error}");
        assert_eq!(waiting_incident_card(&test.app, &format!("jam-incident:{id}:1")), Some(card));
        assert!(test.record().incidents[0].resolution.is_none());
    }

    test.app.answer(ROOT, card, Answer { values: vec!["Retry".into()], by: USER.into(), ..Default::default() }).await.unwrap();
    let retried = until(|| {
        let run = test.record();
        let session = run.nodes[0].session.as_deref()?;
        (session != worker && decision(&test.app, session).is_some()).then(|| session.to_owned())
    }).await;
    let run = test.record();
    assert!(matches!(&run.incidents[0].resolution, Some(Resolution::Retried { by, .. }) if by == USER));
    assert_eq!(run.nodes[0].visits.last().map(|visit| visit.n), Some(2));

    let (_, second) = close_incident_worker(&test, &retried, 2).await;
    assert_ne!(second, card);
    test.app.answer(ROOT, second, Answer { values: vec!["Skip as pass".into()], by: USER.into(), ..Default::default() }).await.unwrap();
    let run = test.record();
    assert_eq!(run.status, RunStatus::Finished { outcome: Some("pass".into()) });
    assert!(matches!(&run.incidents[1].resolution, Some(Resolution::Skipped { by, outcome, .. }) if by == USER && outcome == "pass"));
    assert!(waiting_incident_card(&test.app, &format!("jam-incident:{id}:2")).is_none());
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn pause_prevents_starts_resume_continues_and_cancel_interrupts_live_nodes() {
    let test = Fixture::new();
    test.lead(None, "ask").await;
    let graph = format!("{CHAIN}\n[[node]]\nid = 'also'\nprompt = 'Concurrent step.'\noutcomes = ['ok']\nafter = ['first']\n");
    test.project_file("jams/control.toml", &graph);
    test.invoke("jammin control");
    let first = test.child("first", None).await;
    let id = test.record().id;
    test.control(&id, "pause");
    assert_eq!(test.record().status, RunStatus::Paused);
    assert_eq!(test.harness.seen().interrupts, 0, "pause does not interrupt ongoing work");
    finish(&test.app, &first, "ok", "First done").await;
    until(|| (test.record().nodes[0].state == NodeState::Done).then_some(())).await;
    assert!(test.boards().load(ROOT).unwrap().by_label("next").is_none());
    assert!(test.boards().load(ROOT).unwrap().by_label("also").is_none());
    until(|| (test.app.library().live(&first).is_none() && test.harness.seen().interrupts > 0).then_some(())).await;
    let interrupts_before_cancel = test.harness.seen().interrupts;
    test.control(&id, "resume");
    let next = test.child("next", None).await;
    let also = test.child("also", None).await;
    test.control(&id, "cancel");
    until(|| (test.app.library().live(&next).is_none() && test.app.library().live(&also).is_none()
        && test.harness.seen().interrupts >= interrupts_before_cancel + 2).then_some(())).await;
    assert_eq!(test.harness.seen().interrupts - interrupts_before_cancel, 2);
    test.result("Run control cancelled").await;
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn restart_continues_an_unfinished_run_without_replaying_finished_nodes() {
    let mut test = Fixture::new();
    test.lead(None, "ask").await;
    test.project_file("jams/restart.toml", CHAIN);
    test.invoke("jammin restart");
    let first = test.child("first", None).await;
    finish(&test.app, &first, "ok", "First done").await;
    let unfinished = test.child("next", None).await;
    let before = test.record();
    test.reopen().await;
    let after = until(|| {
        let run = test.record();
        let id = run.nodes[1].session.as_deref()?;
        (id != unfinished && decision(&test.app, id).is_some()).then_some(run)
    }).await;
    assert_eq!(before.id, after.id);
    assert_eq!(before.nodes[0], after.nodes[0]);
    let seen = test.harness.seen();
    assert_eq!(seen.prompts.iter().filter(|text| text.starts_with("First step.")).count(), 1);
    assert_eq!(seen.prompts.iter().filter(|text| text.starts_with("Next step.")).count(), 2);
    let restarted = after.nodes[1].session.as_deref().unwrap();
    finish(&test.app, restarted, "ok", "Second done after restart").await;
    test.result("Run restart finished: ok").await;
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn finished_session_worker_is_closed() {
    let test = Fixture::new();
    test.lead(None, "ask").await;
    test.project_file("jams/close-worker.toml", CHAIN);
    test.invoke("jammin close-worker");
    let worker = test.child("first", None).await;
    assert!(test.app.binding(&worker).is_some());

    let mut events = test.app.subscribe();
    finish(&test.app, &worker, "ok", "First done").await;
    until(|| {
        while let Ok(event) = events.try_recv() {
            if matches!(event, omgui_harness_api::workspace::AppEvent::Closed { session } if session == worker) { return Some(()); }
        }
        None
    }).await;
    assert!(test.app.binding(&worker).is_none());
    assert!(test.app.snapshot(&worker).is_ok(), "closing the worker must preserve its journal");
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_graph_can_finish_and_update_its_jobs_after_the_lead_closes() {
    let test = Fixture::new();
    test.lead(None, "ask").await;
    test.project_file("jams/background.toml", CHAIN);
    test.invoke("jammin background");
    let first = test.child("first", None).await;
    test.app.close(ROOT, false).await.unwrap();
    assert!(test.app.binding(ROOT).is_none());
    assert_eq!(test.harness.seen().interrupts, 0, "closing the lead does not stop workers");

    finish(&test.app, &first, "ok", "First done without the lead").await;
    let next = test.child("next", None).await;
    finish(&test.app, &next, "ok", "Second done without the lead").await;
    let boards = test.boards();
    until(|| boards.load(ROOT).ok()?.posts.iter().any(|post| post.content.starts_with("Run background finished: ok")).then_some(())).await;
    let board = test.boards().load(ROOT).unwrap();
    let summary = board.posts.iter().find(|post| post.content.starts_with("Run background finished: ok")).unwrap();
    assert!(summary.content.contains("First done without the lead"));
    assert!(summary.content.contains("Second done without the lead"));

    let dom = test.app.snapshot(ROOT).unwrap();
    for child in [&first, &next] {
        let job = dom.children_of_kind(dom.root().unwrap().id, ElementKind::Job)
            .find(|job| job.str_attr(attr::SESSION) == Some(child.as_str())).unwrap();
        assert_eq!(job.str_attr(attr::STATUS), Some("done"));
    }
    test.app.shutdown().await.unwrap();
}
