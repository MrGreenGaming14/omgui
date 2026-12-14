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
    let mut config = Config::default();
    config.interop.allow("antigravity", false, true);
    config.interop.allow("omp", true, false);
    let saved = Table::try_from(&config).unwrap();
    let expected: Table = "[antigravity]\ntarget = true\n[omp]\ninject = false".parse().unwrap();
    assert_eq!(saved["interop"]["harness"].as_table(), Some(&expected));
    let mut reloaded: Config = saved.try_into().unwrap();
    assert!(reloaded.interop.target("antigravity") && !reloaded.interop.inject("omp"));
    reloaded.interop.allow("antigravity", false, false);
    reloaded.interop.allow("omp", true, true);
    assert!(!Table::try_from(&reloaded).unwrap().contains_key("interop"));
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
