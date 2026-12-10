use super::*;

fn chain(chain: &[&str]) -> ModelSettings {
    ModelSettings { roles: vec![RoleChain { role: "default".into(), chain: chain.iter().map(|entry| (*entry).to_owned()).collect() }], ..ModelSettings::default() }
}

fn known() -> Vec<String> { ["anthropic/opus", "anthropic/sonnet", "openai/gpt"].map(str::to_owned).to_vec() }

fn entries(state: &State) -> &[String] { &state.draft.base.roles[0].chain }

#[test]
fn tab_completion_cycles_matches_in_rank_order() {
    let mut state = State::new(chain(&["a/b"]), known());
    state.update(Msg::ChainInput(0, "anth".into()));
    assert!(state.complete(Focus::Chain(0)));
    assert_eq!(state.chain_inputs[0], "anthropic/opus");
    assert!(state.complete(Focus::Chain(0)));
    assert_eq!(state.chain_inputs[0], "anthropic/sonnet");
    state.update(Msg::ChainInput(0, "zzz".into()));
    assert!(!state.complete(Focus::Chain(0)));
    assert_eq!(state.chain_inputs[0], "zzz");
}

#[test]
fn tab_completion_leaves_exact_model_unchanged() {
    let mut state = State::new(chain(&["anthropic/opus"]), known());
    assert!(!state.complete(Focus::Entry(0, 0)));
}

#[test]
fn effort_choices_follow_the_selected_models_native_levels() {
    assert_eq!(effort_options(&[], EFFORT_DEFAULT), ["default"]);
    assert_eq!(effort_options(&["off".into(), "high".into()], "high"), ["default", "off", "high"]);
}

#[test]
fn in_place_entry_edits_keep_native_order_and_comma_candidates() {
    let mut state = State::new(chain(&["anthropic/opus:high,openai/gpt:low", "openai/gpt"]), known());
    state.update(Msg::ChainModel(0, 1, "anthropic/sonnet".into()));
    state.update(Msg::ChainEffort(0, 1, "low".into()));
    assert_eq!(entries(&state).to_vec(), ["anthropic/opus:high,openai/gpt:low", "anthropic/sonnet:low"]);
    state.update(Msg::ChainEffort(0, 0, EFFORT_DEFAULT.into()));
    assert_eq!(entries(&state)[0], "anthropic/opus:high,openai/gpt");
    state.update(Msg::ChainEffort(0, 0, "max".into()));
    assert_eq!(entries(&state)[0], "anthropic/opus:high,openai/gpt:max");
}

#[test]
fn in_place_entry_completion_preserves_position_and_effort() {
    let mut state = State::new(chain(&["a/b", "anthropic/sonnet:high", "c/d"]), known());
    state.update(Msg::ChainModel(0, 1, "anth".into()));
    assert!(state.complete(Focus::Entry(0, 1)));
    assert_eq!(entries(&state).to_vec(), ["a/b", "anthropic/opus:high", "c/d"]);
    state.update(Msg::ChainEffort(0, 1, "high".into()));
    state.update(Msg::ChainModel(0, 1, "anth:high".into()));
    assert!(state.complete(Focus::Entry(0, 1)));
    assert_eq!(entries(&state).to_vec(), ["a/b", "anthropic/opus:high", "c/d"]);
}

#[test]
fn typed_text_protects_a_reload_without_enabling_save() {
    let mut state = State::new(chain(&["a/b"]), known());
    assert!(!state.is_dirty() && !state.can_save());
    state.update(Msg::NewRole("backup".into()));
    state.update(Msg::ChainInput(0, "openai/".into()));
    state.update(Msg::NewOverride("openai/".into()));
    assert!(!state.is_dirty(), "nothing committed, so Save stays off");
    assert!(state.has_pending(), "unfinished text must survive a disk reload");
}

#[test]
fn editing_during_save_cannot_reintroduce_an_old_draft() {
    let mut state = State::new(chain(&["a/b"]), known());
    state.update(Msg::ChainModel(0, 0, "a/sent".into()));
    state.update(Msg::ChainInput(0, "openai/".into()));
    let sent = state.begin_save().unwrap();
    assert_eq!(sent.roles[0].chain, vec!["a/sent"]);
    state.update(Msg::ChainModel(0, 0, "a/ignored".into()));
    state.saved(chain(&["a/canonical"]));
    assert_eq!(entries(&state).to_vec(), ["a/canonical"]);
    assert_eq!(state.chain_inputs[0], "openai/");
    assert!(!state.is_dirty());
}

#[test]
fn a_clean_save_adopts_the_canonical_values() {
    let mut state = State::new(chain(&["a/b"]), known());
    state.update(Msg::ChainModel(0, 0, "a/sent".into()));
    drop(state.begin_save());
    state.saved(chain(&["a/canonical"]));
    assert_eq!(entries(&state).to_vec(), ["a/canonical"]);
    assert!(!state.is_dirty() && !state.has_pending());
}

#[test]
fn a_conflict_blocks_save_until_the_disk_copy_is_reloaded() {
    let mut state = State::new(chain(&["a/b"]), known());
    state.update(Msg::ChainModel(0, 0, "a/edited".into()));
    state.set_conflict();
    assert!(state.conflict() && state.has_pending());
    assert!(!state.can_save());
    assert!(state.begin_save().is_none());
    state.update(Msg::Revert);
    assert!(!state.conflict() && !state.is_dirty());
}
