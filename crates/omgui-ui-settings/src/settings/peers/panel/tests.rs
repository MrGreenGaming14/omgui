#[test]
fn grant_scopes_use_issue_time_and_resolve_folders() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap();
    let folder = Resource::Folder { path: path.into() };
    let now = 55;
    for (resource, permission, allowed) in [(Resource::FutureSessions { after_ms: 0 }, Permission::Fork, true), (folder.clone(), Permission::Drive, true), (folder.clone(), Permission::Suggest, false), (Resource::Sandbox, Permission::View, false)] {
        assert_eq!(scopes(resource, permission, false, now).is_ok(), allowed);
    }
    assert_eq!(scopes(Resource::FutureSessions { after_ms: 0 }, Permission::View, false, now).unwrap()[0].resource, Resource::FutureSessions { after_ms: now });
    let s = scopes(folder, Permission::Drive, false, now).unwrap();
    assert_eq!(s[0].resource, Resource::Folder { path: omgui_util::fs::canonicalize(path).unwrap().to_str().unwrap().into() });
    assert_eq!(s[0].actions, [Action::Read, Action::Write].into());
}

#[test]
fn add_key_problems_name_the_own_key() {
    let key = || Node::parse_key(&omgui_trust::NodeIdentity::generate().unwrap().public_key().to_string()).unwrap();
    let (own, other) = (key(), key());
    assert_eq!(key_problem(&own.to_string(), own), Some(OWN_KEY));
    assert_eq!(key_problem(&format!("  {own} "), own), Some(OWN_KEY));
    assert_eq!(key_problem("not-a-key", own), Some(INVALID_KEY));
    assert_eq!(key_problem("", own), None);
    assert_eq!(key_problem(&other.to_string(), own), None);
}
