use super::*;

#[tokio::test]
async fn codex_plugins_split_installed_and_available_listings() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("project");
    std::fs::create_dir(&cwd).unwrap();
    std::fs::write(cwd.join("installed.json"), br#"{"installed":[{"pluginId":"review@team","name":"review","marketplaceName":"team","version":"1.0"}],"available":[]}"#).unwrap();
    std::fs::write(cwd.join("available.json"), br#"{"installed":[],"available":[{"pluginId":"review@other","name":"review","marketplaceName":"other"}]}"#).unwrap();
    let program = omgui_backend::account_support::fake_program(dir.path(), "codex-list", r#"
case "$*" in
  'plugin list --json') cat installed.json ;;
  'plugin list --available --json') printf 'Warning: failed to list remote marketplace plugins\n' >&2; cat available.json ;;
  *) exit 2 ;;
esac
"#);
    let installed_rows = installed("codex", &program, &cwd).await;
    assert_eq!(installed_rows.rows.len(), 1);
    assert_eq!((installed_rows.rows[0].id.as_str(), installed_rows.rows[0].version.as_deref()), ("review@team", Some("1.0")));
    assert!(installed_rows.notices.is_empty());
    let available_rows = available("codex", &program, &cwd).await;
    assert_eq!(available_rows.rows[0].id, "review@other");
    assert_eq!(available_rows.notices, ["Codex could not read its remote catalog; local results are shown."]);
}

#[tokio::test]
async fn codex_available_failures_stay_out_of_the_installed_listing() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("fixture.json"), br#"{"installed":[{"pluginId":"review@team","name":"review","marketplaceName":"team","version":"1.0"}],"available":[]}"#).unwrap();
    let program = omgui_backend::account_support::fake_program(dir.path(), "codex-available-fails", r#"
case "$*" in
  'plugin list --json') cat fixture.json ;;
  *) echo 'error: marketplace download failed' >&2; exit 3 ;;
esac
"#);
    let installed_rows = installed("codex", &program, dir.path()).await;
    assert_eq!(installed_rows.rows[0].id, "review@team");
    assert!(installed_rows.notices.is_empty());
    let available_rows = available("codex", &program, dir.path()).await;
    assert!(available_rows.rows.is_empty());
    assert_eq!(available_rows.notices.len(), 1);
    assert!(available_rows.notices[0].starts_with("Codex plugin discovery failed ("));
}

#[tokio::test]
async fn codex_plugins_reports_an_old_binary_instead_of_an_empty_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let program = omgui_backend::account_support::fake_program(dir.path(), "old-codex", "echo 'error: unrecognized subcommand plugin' >&2\nexit 2");
    let installed_rows = installed("codex", &program, dir.path()).await;
    assert_eq!(installed_rows.notices, ["This Codex version does not support JSON plugin discovery."]);
}

#[test]
fn codex_output_without_the_requested_list_is_an_error_not_an_empty_list() {
    assert_eq!(parse_codex(br#"{"available":[]}"#, false).unwrap_err(), "Invalid Codex plugin inventory: missing `installed`.");
    assert!(parse_codex(br#"{"installed":[]}"#, false).unwrap().rows.is_empty(), "the other half may be absent");
}

#[test]
fn codex_rows_keep_their_policies_and_user_scope() {
    let listing = parse_codex(
        br#"{"installed":[{"pluginId":"review@team","name":"review","marketplaceName":"team","version":"1.0","installed":true,"enabled":true,"installPolicy":"AVAILABLE","authPolicy":"ON_INSTALL"}],"available":[]}"#,
        false,
    )
    .unwrap();
    let row = &listing.rows[0];
    assert_eq!((row.install_policy.as_deref(), row.auth_policy.as_deref()), (Some("AVAILABLE"), Some("ON_INSTALL")));
    assert_eq!(row.scope.as_deref(), Some("user"));
    let bare = parse_codex(br#"{"installed":[{"pluginId":"review@team","name":"review","marketplaceName":"team"}],"available":[]}"#, false).unwrap();
    assert_eq!((bare.rows[0].install_policy.as_deref(), bare.rows[0].auth_policy.as_deref()), (None, None));
}

#[test]
fn codex_inventory_skips_leading_warning_lines_and_rejects_trailing_junk() {
    let listing = parse_codex(
        b"WARNING: ignoring PATH aliases\n{\"installed\":[{\"pluginId\":\"review@team\",\"name\":\"review\",\"marketplaceName\":\"team\"}],\"available\":[]}",
        false,
    )
    .unwrap();
    assert_eq!(listing.rows[0].id, "review@team");
    assert_eq!(codex_json(b"only noise\n").unwrap_err(), "no JSON document");
    assert!(parse_codex(b"{\"installed\":[]}\njunk", false).is_err());
    assert!(parse_codex(b"{\"installed\":[]}\n{\"installed\":[]}", false).is_err());
}

#[test]
fn installed_codex_bundles_are_found_in_its_cache_and_fill_the_row() {
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("plugins/cache/remote/github/0.1.13");
    std::fs::create_dir_all(bundle.join(".codex-plugin")).unwrap();
    std::fs::write(bundle.join(".codex-plugin/plugin.json"), r#"{"name":"github","description":"Inspect repositories.","author":{"name":"OpenAI"},"homepage":"https://github.com/","interface":{"category":"Developer Tools"}}"#).unwrap();
    let mut listing = parse_codex(br#"{"installed":[
            {"pluginId":"github@remote","name":"github","marketplaceName":"remote","version":"0.1.13","installed":true,"source":{"source":"remote"}},
            {"pluginId":"gone@remote","name":"gone","marketplaceName":"remote","version":"1.0","installed":true},
            {"pluginId":"x@remote","name":"..","marketplaceName":"remote","version":"0.1.13","installed":true}
        ],"available":[]}"#, false).unwrap();
    codex_bundles(&mut listing.rows, dir.path());
    let github = &listing.rows[0];
    assert_eq!(github.local.as_deref(), Some(omgui_exec::paths::canonicalize(&bundle).unwrap().as_path()));
    assert_eq!((github.description.as_deref(), github.publisher.as_deref()), (Some("Inspect repositories."), Some("OpenAI")));
    assert_eq!((github.homepage.as_deref(), github.category.as_deref()), (Some("https://github.com/"), Some("Developer Tools")));
    assert_eq!(listing.rows[1].local, None, "a bundle missing from the cache stays unknown");
    assert_eq!(listing.rows[2].local, None, "a path-like name never leaves the cache");
}
