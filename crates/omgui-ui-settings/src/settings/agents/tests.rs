use super::*;

#[test]
fn delete_names_saved_agent_not_draft() {
    let dir = tempfile::tempdir().unwrap();
    let alpha = agents::write(&dir.path().join("agents"), &AgentDefinition::new("alpha", "Alpha agent").unwrap(), Overwrite::No).unwrap();
    let mut state = State { agent_dir: Some(dir.path().to_owned()), ..State::default() };
    state.relist(dir.path());
    state.edit_path(&alpha);
    state.name = "beta".to_owned();

    state.pending = Some(Pending::Delete(alpha.clone()));
    assert_eq!(state.confirmation().unwrap().0, "Delete alpha?");
    assert!(state.delete(&alpha, dir.path()).is_some_and(|notice| notice.starts_with("Deleted alpha.")));
}
