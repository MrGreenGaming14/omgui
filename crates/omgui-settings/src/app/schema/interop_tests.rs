use super::*;

#[test]
fn interop_controls_injection_and_targeting_independently() {
    let defaults = Config::default().interop;
    assert!(defaults.inject("omp") && defaults.target("omp"));
    assert!(!defaults.inject("antigravity") && !defaults.target("antigravity"), "Antigravity is opt-in");
    let config: Config = toml::from_str("[interop.harness.omp]\ninject = false\n[interop.harness.antigravity]\ntarget = true").unwrap();
    assert!(!config.interop.inject("omp") && config.interop.target("omp"));
    assert!(!config.interop.inject("antigravity") && config.interop.target("antigravity"), "an opt-in field stays off unless set");
    let disabled = InteropSettings { enabled: false, ..config.interop.clone() };
    assert!(!disabled.inject("codex") && !disabled.target("antigravity") && disabled.allows("antigravity", false));
}

#[test]
fn interop_choices_store_only_departures_from_each_harness_default() {
    let mut interop = InteropSettings::default();
    interop.allow("antigravity", false, true);
    interop.allow("omp", true, false);
    assert!(interop.target("antigravity") && !interop.inject("omp"));
    let saved = toml::to_string(&Config { interop: interop.clone(), ..Config::default() }).unwrap();
    let reloaded: Config = toml::from_str(&saved).unwrap();
    assert_eq!(reloaded.interop, interop, "{saved}");
    interop.allow("antigravity", false, false);
    interop.allow("omp", true, true);
    assert!(interop.is_default(), "returning to the defaults leaves no overrides: {interop:?}");
}

#[test]
fn claude_and_codex_can_inject_but_require_separate_target_and_caller_opt_ins() {
    let mut config = Config::default();
    for harness in ["claude-code", "codex"] {
        let policy = &mut config.interop;
        assert!(policy.inject(harness));
        assert!(!policy.target(harness));
        assert!(!policy.follows_caller_mode(harness));
        policy.follow_caller_mode(harness, true);
        assert!(!policy.target(harness));
        policy.allow(harness, false, true);
    }
    let saved = toml::to_string(&config).unwrap();
    let mut reloaded: Config = toml::from_str(&saved).unwrap();
    for harness in ["claude-code", "codex"] {
        assert!(reloaded.interop.target(harness) && reloaded.interop.follows_caller_mode(harness));
        reloaded.interop.follow_caller_mode(harness, false);
        reloaded.interop.allow(harness, false, false);
    }
    assert!(reloaded.interop.is_default());
}
