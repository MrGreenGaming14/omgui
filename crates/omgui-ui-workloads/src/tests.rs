use super::*;
use omgui_harness::account_support::SystemUrlOpener;
use omgui_harness::omp::account::OmpLaunch;
use omgui_harness::omp::{OmpProgram, OneShot};
use omgui_trust::{KeySource, NodeIdentity};
use omgui_ui_core::app::FeatureMsg as _;
use omgui_ui_core::services::{Dirs, Harnesses, NodeServices, Parts, Services, models_parts, small_model};
use omgui_ui_core::shell::Shell;

fn test_app(path: &std::path::Path) -> App {
    let dirs = Dirs::new(path.join("omgui"));
    let node = NodeServices::open(NodeIdentity::from_secret_bytes(&[1; 32]), "testhost".into(),
        KeySource::Memory { reason: "test".into() }, &dirs.data).unwrap();
    let harnesses = Harnesses::default();
    let omp_program = OmpProgram::from(path.join("no-omp"));
    let launch = OmpLaunch { executable: omp_program.clone(), cwd: None, env: Vec::new() };
    let parts = Parts {
        models: models_parts(launch, &harnesses),
        summarizer: small_model(OneShot::with_program(omp_program.clone(), dirs.data.clone())),
        harnesses,
        omp_program,
        home: path.join("home"),
        opener: Arc::new(SystemUrlOpener),
    };
    let services = Services::assemble(node, dirs, path.to_owned(), parts).unwrap();
    let (shell, _) = Shell::new(&services.config.load().unwrap(), &[]);
    let mut app = App::new(services, shell, None);
    app.insert_state(State::default());
    app
}

#[test]
fn attribution_requires_one_group_to_dominate_the_total_charge() {
    let group = |id: u64, resident| Group { id, owner: Owner::Session(id.to_string()), usage: Usage { resident, ..Usage::default() }, paused: false };
    let mut snapshot = Snapshot {
        protection: Protection::Active(workload::Limits::default()), total: Usage { memory: 300, ..Usage::default() },
        groups: vec![group(1_u64, 199), group(2, 101)],
    };
    assert!(dominant_group(&snapshot).is_none());
    snapshot.groups[0].usage.resident = 200;
    assert_eq!(dominant_group(&snapshot).map(|group| group.id), Some(1));
    snapshot.groups[1].usage.resident = 200;
    assert!(dominant_group(&snapshot).is_none());
}

#[test]
fn force_stop_confirmation_cannot_be_replayed_for_another_or_departed_group() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = test_app(dir.path());
    let group = Group { id: 1, owner: Owner::Job("job".into()), usage: Usage { tasks: 1, ..Usage::default() }, paused: false };
    let snapshot = |groups| Snapshot { protection: Protection::Active(workload::Limits::default()), total: Usage::default(), groups };
    drop(Msg::Sampled(Ok((Instant::now(), snapshot(vec![group])))).update(&mut app));
    drop(Msg::AskStop(1).update(&mut app));
    drop(Msg::ConfirmStop(2).update(&mut app));
    assert_eq!(app.process_manager().confirmation, Some(1));
    assert!(app.process_manager().pending.is_none());
    drop(Msg::Sampled(Ok((Instant::now(), snapshot(Vec::new())))).update(&mut app));
    drop(Msg::ConfirmStop(1).update(&mut app));
    assert_eq!(app.process_manager().confirmation, None);
    assert!(app.process_manager().pending.is_none());
}

#[test]
fn pressure_needs_three_over_limit_samples_and_two_rises_from_the_same_offender() {
    let mut p = Pressure::default();
    assert!(!p.observe(true, Some(1), false));
    assert!(!p.observe(true, Some(1), true));
    assert!(!p.observe(true, Some(2), true));
    assert!(!p.observe(true, Some(2), true));
    assert!(!p.observe(true, Some(2), false));
    assert!(!p.observe(true, Some(2), true));
    assert!(p.observe(true, Some(2), true));
}

#[test]
fn pressure_interrupts_once_until_the_budget_recovers() {
    let mut p = Pressure::default();
    assert!(!p.observe(true, Some(1), false));
    assert!(!p.observe(true, Some(1), true));
    assert!(p.observe(true, Some(1), true));
    assert!(!p.observe(true, None, true));
    for _ in 0..4 { assert!(!p.observe(true, Some(2), true)); }
    assert!(!p.observe(false, None, false));
    assert!(!p.observe(true, Some(2), false));
    assert!(!p.observe(true, Some(2), true));
    assert!(p.observe(true, Some(2), true));
}

#[test]
fn cpu_is_elapsed_core_utilization_and_handles_counter_resets() {
    assert_eq!(cpu_percent(5_000_000, 2_000_000, Duration::from_secs(2)), Some(150.0));
    assert_eq!(cpu_percent(1, 2, Duration::from_secs(2)), None);
    assert_eq!(cpu_percent(1, 0, Duration::ZERO), None);
}
