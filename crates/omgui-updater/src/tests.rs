use super::*;
use crate::model::{CheckResult, GateCheck};

fn v(s: &str) -> Version { Version::parse(s).unwrap() }

fn harmful(to: &str, gated_by: Option<&str>) -> GateReport {
    GateReport { product: "omp".into(), from: v("18.0.0"), to: v(to), checks: vec![CheckResult::harmful(GateCheck::ToolSchemas, vec!["x".into()])], gated_by: gated_by.map(v) }
}

#[test]
fn verdicts_from_another_app_build_are_forgotten() {
    let mut state = UpdaterState::default();
    state.record(&harmful("19.0.0", Some("0.1.1-nightly.11")), 0);
    state.reports.insert("omp".into(), harmful("19.0.0", Some("0.1.1-nightly.11")));
    state.pending_swap.insert("codex".into(), v("1.0.0"));
    let mut same = state.clone();
    same.forget_stale_gates(Some(&v("0.1.1-nightly.11")));
    assert_eq!(same, state, "the build that made them keeps them");
    state.forget_stale_gates(Some(&v("0.1.1-nightly.13")));
    assert!(state.held.is_empty() && state.reports.is_empty(), "a new build gates again");
    assert_eq!(state.pending_swap.get("codex"), Some(&v("1.0.0")), "a chosen swap stays");
}

#[test]
fn a_newer_offer_replaces_a_hold_and_skipping_can_be_undone() {
    let mut state = UpdaterState::default();
    state.record(&harmful("19.0.0", None), 0);
    state.supersede_hold("omp", &v("19.0.0"));
    assert!(state.held.contains_key("omp"), "the same version stays held");
    state.supersede_hold("omp", &v("19.1.0"));
    assert!(state.held.is_empty());

    state.record(&harmful("19.1.0", None), 0);
    assert_eq!(state.apply_choice("omp", &v("18.0.0"), HoldChoice::Wait), None);
    assert!(!state.offer_allowed("omp", &v("19.1.0")) && state.offer_allowed("omp", &v("19.2.0")));
    state.waits.remove("omp");
    assert!(state.offer_allowed("omp", &v("19.1.0")), "stop skipping offers it again");
}

#[test]
fn historical_identity_is_pinned_to_the_migration_range() {
    use crate::attest::Attester;
    use crate::service::attesters_for;
    let old = Attester::github_workflow("MrGreenGaming14/omp-gui", "nightly.yml", "refs/heads/main");
    let new = Attester::github_workflow("MrGreenGaming14/omgui", "nightly.yml", "refs/heads/main");
    let app = default_products(v("0.1.1-nightly.778")).into_iter().find(|p| p.id == crate::APP).unwrap();
    for version in ["0.1.0", "0.1.1-nightly.15", "0.1.1-nightly.778"] {
        let attesters = attesters_for(&app, &v(version));
        assert!(attesters.contains(&old), "{version} keeps the historical identity");
        assert!(attesters.contains(&new), "{version} accepts the current identity");
    }
    for version in ["0.1.1-nightly.779", "0.1.1-nightly.49020324943", "0.1.1", "2.0.0"] {
        let attesters = attesters_for(&app, &v(version));
        assert!(!attesters.contains(&old), "{version} retires the historical identity");
        assert!(attesters.contains(&new), "{version} accepts the current identity");
    }
    let mut only_old = app;
    only_old.attesters = vec![old.clone()];
    assert_eq!(attesters_for(&only_old, &v("0.1.1-nightly.778")), vec![old]);
    assert!(attesters_for(&only_old, &v("0.1.1-nightly.779")).is_empty());
}
