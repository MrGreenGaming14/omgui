//! Opt-in capacity experiment: requires Linux systemd user delegation, a configured OMP model,
//! and consent for ten model calls. All sessions and work files are confined to a temporary directory.
#![cfg(target_os = "linux")]
use omgui_app::{Application, delegation::Delegate};
use omgui_bus::{Authorize, JournalOptions, NodeKey, SessionId, Store};
use omgui_contracts_harness::SessionConfig;
use omgui_core::{CallStatus, Dom, Draft, ElementKind, PatchSink, TurnStatus, Value, attr};
use omgui_harness::{
    omp::{OmpAdapter, OmpAdapterConfig},
    registry::OMP_APPROVAL_MODES,
};
use omgui_session::library::Library;
use omgui_util::{
    error::{Errc, Result, fail},
    workload::{self, PressureState, Protection},
};
use serde_json::json;
use std::{
    fs,
    sync::Arc,
    time::{Duration, Instant},
};

struct LocalOnly;
impl Authorize for LocalOnly {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> {
        fail(Errc::PermissionDenied, "local only")
    }
}
struct Scope;
impl Drop for Scope {
    fn drop(&mut self) {
        workload::shutdown();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "ten real OMP model calls; set OMGUI_BENCH_MODEL and OMGUI_PRESSURE_MODE=enforce"]
async fn ten_real_omp_delegates_hold_simultaneous_tool_calls() {
    let model = std::env::var("OMGUI_BENCH_MODEL").expect("choose an authenticated OMP model");
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("work");
    fs::create_dir(&cwd).unwrap();
    fs::write(cwd.join("hold.py"),"import pathlib,sys,time\np=pathlib.Path(__file__).parent\n(p / ('active-'+str(int(sys.argv[1])))).touch()\nt=time.monotonic()\nwhile not (p/'release').exists() and time.monotonic()-t<180:time.sleep(.2)\n").unwrap();
    let Protection::Active(limits) = workload::init() else {
        panic!("systemd workload delegation required")
    };
    let _guard = Scope;
    let pressure = workload::pressure_status();
    assert!(pressure.enforce && pressure.state != PressureState::Hold);
    let store = Store::new(dir.path().join("journals"), JournalOptions::default()).unwrap();
    let app = Application::new(
        Arc::new(Library::new(store, NodeKey([1; 32]), Arc::new(LocalOnly))),
        dir.path().join("app"),
        "benchmark".into(),
    );
    app.config()
        .edit(|cfg| cfg.interop.max_children = 10)
        .unwrap();
    let mut adapter = OmpAdapterConfig::new("benchmark", dir.path().join("state"));
    adapter.session_dir = Some(dir.path().join("omp-sessions"));
    app.register_adapter(Arc::new(OmpAdapter::new(adapter)), OMP_APPROVAL_MODES);
    app.start(
        "omp",
        SessionConfig {
            session_id: "lead".into(),
            cwd: cwd.clone(),
            model: Some(model.clone()),
            approval_mode: Some("yolo".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let parent = app.library().live("lead").unwrap().writer;
    let root = parent.with_dom(|dom| dom.root().unwrap().id);
    let turn = parent
        .commit(Draft::insert(
            root,
            ElementKind::Turn,
            [(attr::STATUS, TurnStatus::Running)],
            "",
        ))
        .unwrap()
        .node;
    let start = Instant::now();
    let mut updates = Vec::new();
    for i in 0..10 {
        let args = json!({"task":format!("Run exactly this blocking bash tool call: python3 hold.py {i} . Wait for it to return, then answer done. Do not background it."),"harness":"omp","access":"full","model":model,"mode":"async","request_id":format!("capacity-{i}")});
        let call = parent
            .commit(Draft::insert(
                turn,
                ElementKind::Call,
                [
                    (attr::TOOL, Value::from("mcp__loa__delegate")),
                    (attr::STATUS, CallStatus::Running.into()),
                ],
                "",
            ))
            .unwrap()
            .node;
        parent
            .commit(Draft::insert(
                call,
                ElementKind::Input,
                [(attr::FORMAT, "json")],
                args.to_string(),
            ))
            .unwrap();
        let req: Delegate = serde_json::from_value(args).unwrap();
        loop {
            match app.delegate("lead", req.clone()).await {
                Ok((_, status, _)) => {
                    updates.push(status);
                    break;
                }
                Err("session_starting") if start.elapsed() < Duration::from_secs(100) => {
                    tokio::time::sleep(Duration::from_millis(100)).await
                }
                Err(e) => panic!("delegate {i}: {e}"),
            }
        }
    }
    let mut max_tasks = 0;
    let mut holds = 0;
    loop {
        let snapshot = workload::snapshot();
        max_tasks = max_tasks.max(snapshot.total.tasks);
        holds += usize::from(workload::pressure_status().state == PressureState::Hold);
        for (i, status) in updates.iter().enumerate() {
            let v = status.borrow();
            assert!(
                !omgui_app::delegation::terminal(&v),
                "worker {i} ended early: {}", &*v
            );
        }
        if (0..10).all(|i| cwd.join(format!("active-{i}")).is_file()) {
            println!(
                "10/10 simultaneous tool calls; {} charged tasks, peak sampled {}, emergency cap {}, memory {} MiB, {} Hold observations, elapsed {:.1}s",
                snapshot.total.tasks,
                max_tasks,
                limits.tasks,
                snapshot.total.memory / 1048576,
                holds,
                start.elapsed().as_secs_f64()
            );
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(150),
            "timed out waiting for ten workers; peak sampled tasks {max_tasks}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(holds, 0);
    fs::write(cwd.join("release"), "").unwrap();
    app.shutdown().await.unwrap();
}
