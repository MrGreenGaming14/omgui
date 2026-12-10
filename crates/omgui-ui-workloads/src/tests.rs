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
fn hold_distinguishes_observation_from_enforcement_in_the_rendered_view() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = test_app(dir.path());
    for (enforce, message) in [(false, "Hold (shadow mode) · launches would queue; still admitting"), (true, "Hold · queuing new background launches")] {
        let snapshot = Snapshot { protection: Protection::Active(workload::Limits { tasks: 8192, ..Default::default() }),
            total: Usage { tasks: 790, ..Default::default() }, groups: Vec::new() };
        drop(Msg::Sampled(Ok((Instant::now(), snapshot, Some(PressureState::Hold), enforce))).update(&mut app));
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(640.0, 450.0), view(&app));
        assert!(ui.find(message).is_ok());
        if let Some(dir) = std::env::var_os("OMGUI_PRESSURE_PNG") {
            let path = std::path::PathBuf::from(dir).join(if enforce { "enforced.png" } else { "shadow.png" });
            assert!(ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(path).unwrap());
        }
    }
}

#[test]
fn force_stop_confirmation_cannot_be_replayed_for_another_or_departed_group() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = test_app(dir.path());
    let group = Group { id: 1, owner: Owner::Job("job".into()), usage: Usage { tasks: 1, ..Usage::default() }, paused: false };
    let snapshot = |groups| Snapshot { protection: Protection::Active(workload::Limits::default()), total: Usage::default(), groups };
    drop(Msg::Sampled(Ok((Instant::now(), snapshot(vec![group]), Some(PressureState::Normal), false))).update(&mut app));
    drop(Msg::AskStop(1).update(&mut app));
    drop(Msg::ConfirmStop(2).update(&mut app));
    assert_eq!(app.process_manager().confirmation, Some(1));
    assert!(app.process_manager().pending.is_none());
    drop(Msg::Sampled(Ok((Instant::now(), snapshot(Vec::new()), Some(PressureState::Normal), false))).update(&mut app));
    drop(Msg::ConfirmStop(1).update(&mut app));
    assert_eq!(app.process_manager().confirmation, None);
    assert!(app.process_manager().pending.is_none());
}

#[test]
fn cpu_is_elapsed_core_utilization_and_handles_counter_resets() {
    assert_eq!(cpu_percent(5_000_000, 2_000_000, Duration::from_secs(2)), Some(150.0));
    assert_eq!(cpu_percent(1, 2, Duration::from_secs(2)), None);
    assert_eq!(cpu_percent(1, 0, Duration::ZERO), None);
}
