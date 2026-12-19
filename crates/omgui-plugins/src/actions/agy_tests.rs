use super::*;

fn action(kind: ActionKind, id: &str) -> Action { Action { harness: ID.into(), kind, target: id.into(), scope: Some("user".into()) } }

#[test]
fn agy_only_accepts_qualified_official_or_partner_catalog_ids() {
    let dir = tempfile::tempdir().unwrap();
    let program = omgui_backend::account_support::fake_program(dir.path(), "fake-agy", "exit 1");
    for catalog in [GOOGLE, PARTNERS] {
        let id = format!("test-plugin@{catalog}");
        let planned = preview(action(ActionKind::Install, &id), &program, dir.path()).unwrap();
        assert_eq!(planned.args(), ["plugin", "install", &id]);
        assert!(planned.program().is_absolute());
    }
    for id in ["bare", "--help@antigravity-plugins-official", "../name@antigravity-plugins-official", "test@custom", "a@antigravity-plugins-official\n", "a@antigravity-plugins-partners@other"] {
        assert!(preview(action(ActionKind::Install, id), &program, dir.path()).is_err(), "{id}");
    }
    assert!(preview(action(ActionKind::Install, "test@antigravity-plugins-official"), &dir.path().join("missing"), dir.path()).is_err());
}

#[test]
fn agy_inventory_uses_reported_state_and_components_without_claiming_acp() {
    let cwd = tempfile::tempdir().unwrap();
    let row = serde_json::json!({"name":"review", "enabled":false, "version":"1.0.0", "source":"antigravity", "path":cwd.path(), "skills":["lint"], "rules":["AGENTS.md"], "hooks":["hooks"]});
    let rows = parse(&serde_json::json!([row]).to_string()).unwrap();
    assert_eq!(rows[0].installed, Installed::Yes { enabled: Some(false) });
    assert_eq!(rows[0].catalog, None, "local origin is not a Google marketplace claim");
    let details = rows[0].native_details.as_ref().unwrap();
    assert_eq!(details.facts[0], ("ACP status", "Not reported by agy".into()));
    assert_eq!(details.components.as_ref().unwrap().iter().map(|c| c.kind).collect::<Vec<_>>(), [ComponentKind::Skill, ComponentKind::Rule, ComponentKind::Hook]);
    assert!(details.warnings[0].contains("Runs hooks"));
    assert!(parse("[{\"name\":\"review\"}]").is_err());
    assert!(parse(&serde_json::json!([row.clone(), row]).to_string()).is_err());
}

#[tokio::test]
async fn agy_install_needs_native_readback_and_accepts_disabled_installation() {
    for (reported, ok) in [(PARTNERS, true), (GOOGLE, false), ("antigravity", true), ("", false)] {
        let dir = tempfile::tempdir().unwrap();
        let id = format!("review@{PARTNERS}");
        let row = serde_json::json!([{"name":"review", "enabled":false, "source":reported, "version":"1.0.0", "path":dir.path()}]);
        let result = if reported.is_empty() { "[]".into() } else { row.to_string() };
        let program = omgui_backend::account_support::fake_program(dir.path(), "fake-agy", &format!(r#"
                [ "$AGY_CLI_DISABLE_AUTO_UPDATE" = true ] || exit 5
                case "$2" in
                  list) [ "$3" = --json ] || exit 6; if [ -f ran ]; then printf '%s\n' '{result}'; else printf '[]\n'; fi ;;
                  install) [ "$3" = '{id}' ] && touch ran ;;
                  *) exit 7 ;;
                esac
            "#));
        let outcome = run(preview(action(ActionKind::Install, &id), &program, dir.path()).unwrap()).await;
        assert_eq!(outcome.ok, ok, "{}", outcome.summary);
    }
}

#[tokio::test]
async fn agy_lifecycle_acts_only_on_the_selected_installation() {
    for (kind, verb, enabled, stale) in [(ActionKind::Enable, "enable", false, false), (ActionKind::Disable, "disable", true, false),
        (ActionKind::Remove, "uninstall", true, false), (ActionKind::Remove, "uninstall", true, true)]
    {
        let dir = tempfile::tempdir().unwrap();
        let row = |enabled, hooks: &[&str]| serde_json::json!([{"name":"review", "enabled":enabled, "source":GOOGLE, "path":dir.path(), "version":"1.0.0", "hooks":hooks}]).to_string();
        let selected = parse(&row(enabled, &[])).unwrap().pop();
        let before = row(enabled, if stale { &["replacement-hook"] } else { &[] });
        let after = if kind == ActionKind::Remove { "[]".into() } else { row(!enabled, &[]) };
        let program = omgui_backend::account_support::fake_program(dir.path(), "fake-agy", &format!(r#"
                case "$2" in
                  list) if [ -f ran ]; then printf '%s\n' '{after}'; else printf '%s\n' '{before}'; fi ;;
                  {verb}) [ "$3" = review ] && touch ran ;;
                  *) exit 7 ;;
                esac
            "#));
        let plan = super::super::preview_with_row(action(kind, "review"), &program, dir.path(), selected).unwrap();
        let outcome = run(plan).await;
        assert_eq!(outcome.ok, !stale, "{}", outcome.summary);
        assert_eq!(dir.path().join("ran").exists(), !stale);
    }
}
