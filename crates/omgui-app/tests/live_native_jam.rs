//! Real OMP acceptance test. Explicit opt-in: requires model credentials and makes four worker calls.
//! Requires Linux delegated cgroups and the stock OMP native worker launcher.
#![cfg(target_os = "linux")]
use omgui_app::Application;
use omgui_bus::{Authorize, JournalOptions, NodeKey, SessionId, Store};
use omgui_contracts_harness::SessionConfig;
use omgui_core::{Dom, Draft};
use omgui_harness::{
    omp::{OmpAdapter, OmpAdapterConfig},
    registry::OMP_APPROVAL_MODES,
};
use omgui_jam::run::{NodeState, RunStatus};
use omgui_session::library::Library;
use omgui_util::{
    error::{Errc, Result, fail},
    workload::{self, Protection},
};
use std::{
    collections::HashSet,
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

struct Local;
impl Authorize for Local {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> {
        fail(Errc::PermissionDenied, "local only")
    }
}
struct Stop;
impl Drop for Stop {
    fn drop(&mut self) {
        workload::shutdown();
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
    let marker = omgui_util::text::unique("audit");
    fs::write(work.join("audit.txt"), &marker).unwrap();
    let wrapper = d.join("omp");
    std::os::unix::fs::symlink(real, d.join("real")).unwrap();
    fs::write(&wrapper, "#!/bin/sh\nbase=${0%/*}\ncase \" $* \" in *' --mode rpc '*|*' --mode rpc-ui '*|*' --mode=rpc '*|*' --mode=rpc-ui '*) echo $$ >> \"$base/launches\";; esac\nexec \"$base/real\" \"$@\"\n").unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let Protection::Active(_) = workload::init() else {
        panic!("needs delegated cgroup")
    };
    let _stop = Stop;
    let store = Store::new(d.join("journals"), JournalOptions::default()).unwrap();
    let app = Application::new(
        Arc::new(Library::new(store, NodeKey([1; 32]), Arc::new(Local))),
        d.join("app"),
        "live-jam".into(),
    );
    let mut cfg = OmpAdapterConfig::new("live-jam", d.join("state"));
    cfg.executable = wrapper;
    cfg.session_dir = Some(d.join("history"));
    app.register_adapter(Arc::new(OmpAdapter::new(cfg)), OMP_APPROVAL_MODES);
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
    let root = app.open_jam("lead").unwrap();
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
    let run = app
        .apply_jam_graph(&root, None, &graph, false, Some(&[]))
        .unwrap();
    let (mut tasks, mut bytes, mut concurrent) = (0, 0, 0);
    let record = loop {
        let r = app.jam_run(&root, &run).unwrap();
        let s = workload::snapshot().total;
        tasks = tasks.max(s.tasks);
        bytes = bytes.max(s.memory);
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
    let board = app.orchestration_boards().unwrap().load(&root).unwrap();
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
