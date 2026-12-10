use super::*;

#[test]
fn status_lines_follow_the_first_matching_rule() {
    use omgui_updater::model::{CheckResult, GateCheck, HeldUpdate};
    let v = |s: &str| Version::parse(s).unwrap();
    let product = |kind, current: Option<&str>| ProductStatus {
        id: "p".into(), label: "p".into(), kind, source: String::new(), current: current.map(v), installed: InstalledStatus::Running, offer: None, newest: None,
        changelog: String::new(), last_check_unix: Some(100), staged: Vec::new(), active: None, report: None, held: None, pending_swap: None, pin: None, waiting_past: None,
        signature: None, restart_required: false, error: None,
    };
    let mut held = product(ProductKind::Omp, Some("19.0.0"));
    let report = |to: &str, checks| GateReport { product: "p".into(), from: v("0.1.0"), to: v(to), checks, gated_by: None };
    let unrun = CheckResult::failed_to_run(GateCheck::Changelog, "omp exited");
    held.held = Some(HeldUpdate { version: v("19.1.0"), report: report("19.1.0", vec![CheckResult::harmful(GateCheck::ToolSchemas, vec![]), CheckResult::harmful(GateCheck::ConfigSchema, vec![]), unrun.clone()]), held_at_unix: 0 });
    let mut unrun_only = product(ProductKind::Omp, Some("19.0.0"));
    unrun_only.held = Some(HeldUpdate { version: v("19.1.0"), report: report("19.1.0", vec![unrun]), held_at_unix: 0 });
    let mut pending = product(ProductKind::App, Some("0.1.0"));
    (pending.pending_swap, pending.report) = (Some(v("0.2.0")), Some(report("0.2.0", Vec::new())));
    let mut overridden = product(ProductKind::Omp, Some("19.0.0"));
    overridden.pending_swap = Some(v("19.1.0"));
    let mut skipping = product(ProductKind::Omp, Some("19.0.0"));
    skipping.waiting_past = Some(v("19.1.0"));
    let mut missing = product(ProductKind::Harness("claude".into()), None);
    (missing.installed, missing.newest) = (InstalledStatus::Missing("not on PATH".into()), Some(v("2.0.14")));
    let cases = [
        (&held, false, Tone::Danger, "19.1.0 held: 2 harmful checks and 1 check that could not run. Update anyway, run the checks again, pin or skip it."),
        (&unrun_only, false, Tone::Danger, "19.1.0 held: 1 check that could not run. Update anyway, run the checks again, pin or skip it."),
        (&pending, true, Tone::Ok, "Checks passed; 0.2.0 swaps in when the running turn ends"),
        (&overridden, false, Tone::Warn, "Ready to swap to 19.1.0 despite the checks"),
        (&skipping, false, Tone::Muted, "Skipping 19.1.0 and older"),
        (&missing, false, Tone::Muted, "Not installed; latest is 2.0.14"),
        (&product(ProductKind::Omp, Some("1.0.0")), false, Tone::Ok, "Up to date"),
    ];
    for (p, running, tone, line) in cases {
        assert_eq!(status(p, running), (tone, line.to_owned()));
    }
}
