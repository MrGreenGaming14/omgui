#![cfg(target_os = "linux")]
use omgui_app::Application;
use omgui_bus_api::NodeKey;
use omgui_harness_runtime::SessionConfig;
use omgui_jam::{board::Boards, run::{NodeState, RunStatus, RunStore}};
use serde_json::json;
use std::{
    path::Path,
    collections::HashSet,
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    time::{Duration, Instant},
};

fn application(d: &Path, executable: &Path) -> Application {
    let app = Application::open_local(d.join("app"), NodeKey([1;32]), "test-node".into()).unwrap();
    app.config().edit(|config| {
        config.harness.executables.insert("omp".into(), executable.to_owned());
    }).unwrap();
    app.refresh_harnesses().unwrap();
    crate::install_extensions(&app).unwrap();
    app
}

fn graph(app: &Application, source: &str) -> (Boards, RunStore, String) {
    let data = app.data_dir().join("extensions/jam");
    let boards = Boards::open(data.join("boards")).unwrap();
    let runs = RunStore::open(data.join("runs")).unwrap();
    let dir = app.data_dir().join("jams");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("acceptance.toml"),source).unwrap();
    app.prepare_orchestrated_prompt("lead", &mut omgui_harness_api::Prompt { text: "jammin acceptance".into(), by:"user".into(), ..Default::default() });
    let run = boards.load("lead").unwrap().runs.last().unwrap().id.clone();
    (boards, runs, run)
}

struct Stop;
impl Drop for Stop {
    fn drop(&mut self) {
        omgui_node_sessions::shutdown_workload();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real OMP and model calls: set OMGUI_JAM_OMP, OMGUI_BENCH_MODEL and OMGUI_JAM_EXECUTION"]
async fn siblings_report_under_distinct_members_and_fan_out_once() {
    let real = PathBuf::from(std::env::var_os("OMGUI_JAM_OMP").expect("absolute OMP executable"));
    assert!(real.is_absolute());
    let mode = std::env::var("OMGUI_JAM_EXECUTION").unwrap();
    assert!(matches!(mode.as_str(), "native" | "session" | "auto"));
    let model = std::env::var("OMGUI_BENCH_MODEL").unwrap();
    let temp = tempfile::tempdir().unwrap();
    let d = temp.path();
    let work = d.join("project");
    fs::create_dir(&work).unwrap();
    let marker = omgui_id::unique("audit");
    fs::write(work.join("audit.txt"), &marker).unwrap();
    let wrapper = d.join("omp");
    std::os::unix::fs::symlink(real, d.join("real")).unwrap();
    fs::write(&wrapper, "#!/bin/sh\nbase=${0%/*}\ncase \" $* \" in *' --mode rpc '*|*' --mode rpc-ui '*|*' --mode=rpc '*|*' --mode=rpc-ui '*) echo $$ >> \"$base/launches\";; esac\nexec \"$base/real\" \"$@\"\n").unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(omgui_node_sessions::init_workload(),None,"needs delegated cgroup");
    let _stop = Stop;
    let app = application(d, &wrapper);
    app.ensure_interop_host().await.unwrap();
    app.start(
        "omp",
        SessionConfig {
            session_id: "lead".into(),
            cwd: work,
            model: Some(model.clone()),
            approval_mode: Some("yolo".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let root = "lead".to_owned();
    let start = Instant::now();
    let launches = || {
        fs::read_to_string(d.join("launches"))
            .unwrap()
            .lines()
            .count()
    };
    let initial = launches();
    assert!(initial > 0);
    let graph=format!(r#"concurrency = 2
[[node]]
id = 'plan'
execution = '{mode}'
model = '{model}'
channel = '#plan'
prompt = 'Post a message titled Plan into #plan using board_post. Then call jam_done with outcome ready, summary Planned, items ["alpha", "beta"].'
outcomes = ['ready']
[[node]]
id = 'audit'
execution = '{mode}'
model = '{model}'
channel = '#audit'
prompt = 'Read audit.txt. Post a message titled Audit into #audit using board_post. Then call jam_done with outcome checked and the exact contents of audit.txt as the summary.'
outcomes = ['checked']
[[node]]
id = 'consume'
execution = '{mode}'
model = '{model}'
for_each = 'plan.items'
prompt = 'Call jam_done with outcome pass and the exact one-word summary {{{{item}}}}.'
outcomes = ['pass']
[[edge]]
from = 'plan'
on = 'ready'
to = 'consume'
"#);
    let (boards, runs, run) = self::graph(&app, &graph);
    let (mut tasks, mut bytes, mut concurrent) = (0, 0, 0);
    let record = loop {
        let r = runs.load(&root, &run).unwrap();
        let (current_tasks, current_memory) = omgui_node_sessions::workload_usage();
        tasks = tasks.max(current_tasks);
        bytes = bytes.max(current_memory);
        concurrent = concurrent.max(
            r.nodes
                .iter()
                .filter(|n| matches!(n.state, NodeState::Running | NodeState::Asked))
                .count(),
        );
        if !matches!(r.status, RunStatus::Running | RunStatus::Paused) {
            break r;
        }
        assert!(start.elapsed() < Duration::from_secs(180), "{:?}", r.nodes);
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let spawned = launches() - initial;
    let board = boards.load(&root).unwrap();
    println!(
        "{mode}: {:.2}s, {spawned} additional OMP RPC launches, {concurrent} concurrent scheduler nodes, {tasks} peak tasks, {} MiB",
        start.elapsed().as_secs_f64(),
        bytes / 1048576
    );
    app.shutdown().await.unwrap();
    assert!(
        matches!(record.status, RunStatus::Finished { .. }),
        "{:?}",
        record
    );
    assert_eq!(record.nodes.len(), 4);
    assert!(record.nodes.iter().all(|n| n.state == NodeState::Done));
    assert_eq!(record.nodes.iter().find(|n| n.node == "audit").unwrap().summary.as_deref(), Some(marker.as_str()));
    let summaries: HashSet<_> = record
        .nodes
        .iter()
        .filter(|n| n.node == "consume")
        .filter_map(|n| n.summary.as_deref())
        .collect();
    assert_eq!(summaries, HashSet::from(["alpha", "beta"]));
    let plan = board
        .posts
        .iter()
        .find(|p| p.channel == "#plan" && p.title == "Plan")
        .unwrap();
    let audit = board
        .posts
        .iter()
        .find(|p| p.channel == "#audit" && p.title == "Audit")
        .unwrap();
    assert_ne!(plan.author, audit.author);
    assert_ne!(plan.author, root);
    assert_ne!(audit.author, root);
    assert!(
        board
            .read(&plan.author, std::slice::from_ref(&audit.id))
            .is_empty()
    );
    assert!(
        board
            .read(&audit.author, std::slice::from_ref(&plan.id))
            .is_empty()
    );
    match mode.as_str() {
        "native" | "auto" => assert_eq!(spawned, 0, "this acceptance run requires a native-capable stock OMP"),
        "session" => assert!(spawned >= 4),
        _ => unreachable!(),
    }
}

#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
#[tokio::test]
async fn native_jam_cancellation_revokes_board_mutations_before_the_worker_acknowledges_start() {
    use omgui_harness::testing::FakeProcess;
    async fn until<T>(mut check: impl FnMut() -> Option<T>) -> T {
        tokio::time::timeout(Duration::from_secs(6),async move {
            loop {
                if let Some(value) = check() { return value; }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap()
    }

    let directory = tempfile::tempdir().unwrap();
    let d = directory.path();
    let omp = FakeProcess::install(d, r#"> {"type":"ready"}
jam > {"type":"ready","protocolVersion":1,"supportsJamWorkers":true,"jamWorkerAccess":["read-only"]}
< set_event_filter filter
> {"type":"response","id":"{{filter}}","command":"set_event_filter","success":true,"data":{}}
< set_subagent_subscription sub
> {"type":"response","id":"{{sub}}","command":"set_subagent_subscription","success":true,"data":{}}
< set_ask_dialog ask
> {"type":"response","id":"{{ask}}","command":"set_ask_dialog","success":true,"data":{}}
< set_host_tools tools
> {"type":"response","id":"{{tools}}","command":"set_host_tools","success":true,"data":{}}
< get_state state
> {"type":"response","id":"{{state}}","command":"get_state","success":true,"data":{"sessionId":"owner"}}
< live_stop voice
> {"type":"response","id":"{{voice}}","command":"live_stop","success":false,"error":"Unknown command"}
jam < start_jam_worker start
jam > {"type":"host_tool_call","id":"allowed","jamAttemptId":"{{start_attempt}}","toolName":"board_post","arguments":{"title":"Before cancelling","content":"Active worker"}}
jam < allowed
await-file cancelled
jam > {"type":"host_tool_call","id":"denied","jamAttemptId":"{{start_attempt}}","toolName":"board_post","arguments":{"title":"After cancelling","content":"Stale worker"}}
jam < denied
jam > {"type":"response","id":"{{start}}","command":"start_jam_worker","success":true,"data":{"workerId":"test-worker","state":"running"}}
jam < cancel_jam_worker cancel
jam > {"type":"response","id":"{{cancel}}","command":"cancel_jam_worker","success":true,"data":{"workerId":"test-worker","state":"cancelled"}}
await-file exit-owner
exit 1
"#).unwrap();
    std::fs::write(d.join("version"), "omp/19.4.4\n").unwrap();
    let app = application(d, omp.executable());
    tokio::time::timeout(Duration::from_secs(6), app.start("omp", SessionConfig {
        session_id: "lead".into(), cwd: d.to_owned(), approval_mode: Some("yolo".into()), ..Default::default()
    })).await.unwrap_or_else(|_| {
        let frames = omp.received();
        panic!("fake OMP lead did not start after {:?}", frames.iter().map(|frame| frame["type"].as_str()).collect::<Vec<_>>());
    }).unwrap();
    let root = "lead".to_owned();
    let graph = r#"
[[node]]
id = 'report'
execution = 'native'
prompt = 'Report to the board'
outcomes = ['ok']
"#;
    let (boards,runs,run) = self::graph(&app, graph);
    let response = |id: &str| omp.received_on_jam_lane().into_iter()
        .find(|frame| frame["type"] == "host_tool_result" && frame["id"] == id);
    let allowed = until(|| response("allowed")).await;
    assert_ne!(allowed["isError"], true, "{allowed}");

    app.extension_action("jam", "jam".into(), "action".into(), json!({"session":root,"action":{"kind":"cancel","run":run}}), false).unwrap();
    let record = runs.load(&root, &run).unwrap();
    assert_eq!(record.status, RunStatus::Cancelled);
    assert_eq!(record.nodes[0].state, NodeState::Cancelled);
    std::fs::write(d.join("cancelled"), b"").unwrap();
    let denied = until(|| response("denied")).await;
    assert_eq!(denied["isError"], true, "{denied}");
    let cancel = until(|| omp.received_on_jam_lane().into_iter().find(|frame| frame["type"] == "cancel_jam_worker")).await;
    assert_eq!(cancel["attemptId"], omp.received_on_jam_lane()[0]["attemptId"]);

    let board = boards.load(&root).unwrap();
    let post = board.posts.iter().find(|post| post.title == "Before cancelling").unwrap();
    assert_ne!(post.author, root);
    assert!(!board.posts.iter().any(|post| post.title == "After cancelling"));
    let mut events = app.subscribe();
    std::fs::write(d.join("exit-owner"), b"").unwrap();
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            if matches!(events.recv().await.unwrap(), omgui_harness_api::workspace::AppEvent::Closed { session } if session == root) { break; }
        }
    }).await.expect("process exit was observed");
    assert!(app.binding(&root).is_none());
    assert!(app.snapshot(&root).is_ok());
    tokio::time::timeout(Duration::from_secs(4), app.shutdown()).await.expect("stop the fake OMP lead").unwrap();
}

#[tokio::test]
async fn install_preserves_existing_board_and_run_directories_without_merging() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let target = root.join("extensions/jam");
    fs::create_dir_all(target.join("runs")).unwrap();
    fs::create_dir(root.join("boards")).unwrap();
    fs::create_dir(root.join("jam-runs")).unwrap();
    fs::write(root.join("boards/archived"), "board").unwrap();
    fs::write(root.join("jam-runs/legacy"), "old").unwrap();
    fs::write(target.join("runs/live"), "new").unwrap();
    for _ in 0..2 {
        let app = Application::open_local(root.into(), NodeKey([1;32]), "test-node".into()).unwrap();
        crate::install_extensions(&app).unwrap();
        assert_eq!(fs::read_to_string(target.join("boards/archived")).unwrap(), "board");
        assert!(!root.join("boards").exists());
        assert_eq!(fs::read_to_string(root.join("jam-runs/legacy")).unwrap(), "old");
        assert_eq!(fs::read_to_string(target.join("runs/live")).unwrap(), "new");
        assert!(!target.join("runs/legacy").exists());
        app.shutdown().await.unwrap();
    }
}
