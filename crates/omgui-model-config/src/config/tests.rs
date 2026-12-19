use super::*;

const CONFIG: &str = "# Global\nmodelRoles:\n  default: anthropic/s # day to day\n  slow: anthropic/o:high\n  plan: \"@slow\"\nretry:\n  maxRetries: 5 # keep\n  fallbackChains:\n    default:\n      - openai/g\n    judge: []\ndisabledProviders:\n  - ollama\n  - path: ~/private\n    providers: [anthropic]\n";

#[test]
fn edits_touch_only_their_keys_and_save_atomically() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yml");
    std::fs::write(&path, CONFIG).unwrap();
    let mut cfg = OmpConfig::load(&path).unwrap();
    assert_eq!((cfg.model_roles().unwrap()[2].candidates.clone(), cfg.fallback_chain("judge").unwrap()), (vec![Selector::parse("@slow").unwrap()], Some(vec![])));
    cfg.set_model_role("default", &[Selector::parse("openai/g:medium").unwrap(), Selector::parse("anthropic/s").unwrap()]).unwrap();
    cfg.set_fallback_chain("default", &[]).unwrap();
    cfg.set_scoped_list(ScopedList::DisabledProviders, &[]).unwrap();
    cfg.set_provider_order(&["anthropic".into(), "openai".into()]).unwrap();
    assert!(cfg.set_provider_order(&["a".into(), "a".into()]).is_err());
    assert!(cfg.set_model_role("judge", &[Selector::parse("t/j:high").unwrap()]).is_err());
    assert!(cfg.clear_model_role("slow").unwrap() && cfg.clear_fallback_chain("judge").unwrap() && cfg.is_edited());
    cfg.save().unwrap();
    let expected = CONFIG
        .replace("default: anthropic/s #", "default: openai/g:medium,anthropic/s #")
        .replace("  slow: anthropic/o:high\n", "")
        .replace("    default:\n      - openai/g\n    judge: []\n", "    default: []\n")
        .replace("disabledProviders:\n  - ollama\n  - path: ~/private\n    providers: [anthropic]\n", "modelProviderOrder:\n  - anthropic\n  - openai\n");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
}
