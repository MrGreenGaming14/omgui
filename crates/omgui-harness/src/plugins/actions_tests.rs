use super::*;

fn plan(target: &str, cwd: &Path) -> Result<Preview, String> {
    preview(Action { harness: "omp".into(), kind: ActionKind::AddMarketplace, target: target.into(), scope: None }, Path::new("/opt/omp"), cwd)
}

#[test]
fn preview_accepts_every_documented_marketplace_source() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("local")).unwrap();
    for source in ["anthropics/claude-plugins-official", "https://github.com/a/b.git", "https://example.com:8443/catalog.json", "git@github.com:a/b.git"] {
        let preview = plan(source, dir.path()).unwrap_or_else(|err| panic!("{source}: {err}"));
        assert_eq!(preview.action().target, source);
        assert!(preview.command().contains("plugin marketplace add"));
    }
    let local = plan("./local", dir.path()).unwrap();
    let resolved = omgui_util::fs::canonicalize(dir.path().join("local")).unwrap();
    assert_eq!(local.args().last().unwrap(), &resolved.to_string_lossy().to_string());
    assert!(local.effects()[0].contains("user profile"));
    assert_eq!(local.warnings().len(), 1);
    assert_eq!(local.reload(), None);
}

#[test]
fn preview_resolves_the_program_once_at_plan_time() {
    let dir = tempfile::tempdir().unwrap();
    let program = crate::account_support::fake_program(dir.path(), "fake-omp-program", "exit 0");
    let planned = preview(Action { harness: "omp".into(), kind: ActionKind::AddMarketplace, target: "owner/repo".into(), scope: None }, &program, dir.path()).unwrap();
    assert_eq!(planned.program(), omgui_util::exec::resolve(&program));
}

#[test]
fn preview_rejects_unsafe_or_unsupported_sources() {
    let dir = tempfile::tempdir().unwrap();
    for source in [
        "", " -x", "-x", "http://example.com/x", "file:///etc/passwd", "ftp://example.com/x", "not a source",
        "a&b", "a|b", "a>b", "a<b", "a^b", "a!b", "a%b", "a\"b",
        "https://", "https://:80/x", "https://example.com:0/x", "https://example.com:99999/x", "https://example.com:abc/x",
        "~", "~user",
    ] {
        assert!(plan(source, dir.path()).is_err(), "{source}");
    }
    let action = Action { harness: "claude".into(), kind: ActionKind::AddMarketplace, target: "a/b".into(), scope: None };
    assert!(preview(action, Path::new("/opt/omp"), dir.path()).is_err());
}

#[test]
fn relative_directory_sources_are_classified_before_they_exist() {
    let dir = tempfile::tempdir().unwrap();
    for source in [".\\missing", "..\\missing", "~/definitely-missing", "~\\definitely-missing"] {
        let error = plan(source, dir.path()).unwrap_err();
        assert!(error.starts_with("No directory at "), "{source}: {error}");
    }
    let absolute = dir.path().join("absent").to_string_lossy().into_owned();
    assert!(plan(&absolute, dir.path()).unwrap_err().starts_with("No directory at "));
}

#[test]
fn only_omp_marketplace_actions_are_native() {
    assert!(capabilities("omp", None).contains(&Capability::Native(ActionKind::AddMarketplace)));
    for harness in ["claude", "codex"] {
        assert!(!capabilities(harness, None).iter().any(|capability| matches!(capability, Capability::Native(_))), "{harness}");
    }
    let installed = Plugin { id: "a@m".into(), name: "a".into(), installed: Installed::Yes { enabled: Some(true) }, ..Plugin::default() };
    assert!(capabilities("omp", Some(&installed)).iter().any(|capability| matches!(capability, Capability::Handoff(ActionKind::Disable, _))));
    let available = Plugin { id: "a@m".into(), name: "a".into(), ..Plugin::default() };
    assert!(matches!(capabilities("claude", Some(&available))[0], Capability::Handoff(ActionKind::Install, _)));
}

#[test]
fn omp_marketplace_plugins_get_native_lifecycle_actions() {
    let row = |installed: Installed| Plugin { id: "review@team".into(), name: "review".into(), catalog: Some("team".into()), installed, ..Plugin::default() };
    assert_eq!(capabilities("omp", Some(&row(Installed::No))), vec![Capability::Native(ActionKind::Install)]);
    assert_eq!(
        capabilities("omp", Some(&row(Installed::Yes { enabled: None }))),
        vec![Capability::Native(ActionKind::Update), Capability::Native(ActionKind::Remove), Capability::Native(ActionKind::Disable)]
    );
    assert_eq!(
        capabilities("omp", Some(&row(Installed::Yes { enabled: Some(false) }))),
        vec![Capability::Native(ActionKind::Update), Capability::Native(ActionKind::Remove), Capability::Native(ActionKind::Enable)]
    );
    let npm = Plugin { id: "dev-link".into(), name: "dev-link".into(), installed: Installed::Yes { enabled: Some(true) }, ..Plugin::default() };
    assert!(capabilities("omp", Some(&npm)).iter().all(|capability| matches!(capability, Capability::Handoff(_, _))));
}

fn scoped(kind: ActionKind, target: &str, scope: Option<&str>, cwd: &Path) -> Result<Preview, String> {
    preview(Action { harness: "omp".into(), kind, target: target.into(), scope: scope.map(str::to_owned) }, Path::new("/opt/omp"), cwd)
}

#[test]
fn plugin_preview_builds_the_exact_scoped_command() {
    let dir = tempfile::tempdir().unwrap();
    for (kind, verb) in [
        (ActionKind::Install, "install"),
        (ActionKind::Update, "upgrade"),
        (ActionKind::Remove, "uninstall"),
        (ActionKind::Enable, "enable"),
        (ActionKind::Disable, "disable"),
    ] {
        let planned = scoped(kind, "code-review@team", Some("project"), dir.path()).unwrap();
        assert_eq!(planned.args(), ["plugin".to_owned(), verb.to_owned(), "code-review@team".to_owned(), "--scope".to_owned(), "project".to_owned()].as_slice());
        assert_eq!((planned.cwd(), planned.action().kind), (dir.path(), kind));
        assert!(planned.reload().is_some());
        if kind == ActionKind::Install {
            assert_eq!(planned.effects()[0], format!("Installs code-review@team for omp at project scope (this workspace: {}).", dir.path().display()));
            assert_eq!(planned.warnings().len(), 2);
            assert!(planned.effects().iter().any(|line| line.contains("other scope")));
        }
    }
    let user = scoped(ActionKind::Install, "code-review@team", Some("user"), dir.path()).unwrap();
    assert_eq!(user.effects()[0], "Installs code-review@team for omp at user scope (every project).");
    assert_eq!(user.warnings().len(), 1);
}

#[test]
fn plugin_preview_rejects_bad_ids_and_scopes() {
    let dir = tempfile::tempdir().unwrap();
    for target in ["", "review", "@team", "review@", "review@team@x", "re view@team", "-review@team", "review@-team", "review/team@x", "review@te am"] {
        assert!(scoped(ActionKind::Install, target, Some("project"), dir.path()).is_err(), "{target}");
    }
    for scope in [None, Some(""), Some("global"), Some("User"), Some("user ")] {
        assert_eq!(scoped(ActionKind::Install, "review@team", scope, dir.path()).unwrap_err(), "Choose user or project scope.");
    }
}

fn claude_scoped(kind: ActionKind, target: &str, scope: Option<&str>, cwd: &Path) -> Result<Preview, String> {
    preview(Action { harness: "claude".into(), kind, target: target.into(), scope: scope.map(str::to_owned) }, Path::new("/opt/claude"), cwd)
}

#[test]
fn claude_catalog_plugins_get_native_lifecycle_actions() {
    let row = |installed: Installed| Plugin { id: "review@team".into(), name: "review".into(), catalog: Some("team".into()), installed, ..Plugin::default() };
    assert_eq!(capabilities("claude", Some(&row(Installed::No))), vec![Capability::Native(ActionKind::Install)]);
    assert_eq!(
        capabilities("claude", Some(&row(Installed::Yes { enabled: Some(true) }))),
        vec![Capability::Native(ActionKind::Update), Capability::Native(ActionKind::Remove), Capability::Native(ActionKind::Disable)]
    );
    assert_eq!(
        capabilities("claude", Some(&row(Installed::Yes { enabled: Some(false) }))),
        vec![Capability::Native(ActionKind::Update), Capability::Native(ActionKind::Remove), Capability::Native(ActionKind::Enable)]
    );
    assert_eq!(
        capabilities("claude", Some(&row(Installed::Yes { enabled: None }))),
        vec![Capability::Native(ActionKind::Update), Capability::Native(ActionKind::Remove)]
    );
    let builtin = Plugin { id: "tool@builtin".into(), name: "tool".into(), catalog: Some("builtin".into()), installed: Installed::Yes { enabled: Some(true) }, ..Plugin::default() };
    assert!(capabilities("claude", Some(&builtin)).iter().all(|capability| !matches!(capability, Capability::Native(_))));
}

#[test]
fn claude_preview_builds_the_exact_scoped_command() {
    let dir = tempfile::tempdir().unwrap();
    let program = Path::new("/opt/claude");
    for (kind, verb) in [
        (ActionKind::Install, "install"),
        (ActionKind::Update, "update"),
        (ActionKind::Remove, "uninstall"),
        (ActionKind::Enable, "enable"),
        (ActionKind::Disable, "disable"),
    ] {
        let planned = claude_scoped(kind, "code-review@team", Some("project"), dir.path()).unwrap();
        let mut expected = vec!["plugin", verb, "code-review@team", "-s", "project"];
        if kind == ActionKind::Remove {
            expected.push("-y");
        }
        expected.push("--json");
        assert_eq!(planned.args(), expected.iter().map(|word| word.to_string()).collect::<Vec<_>>().as_slice());
        assert!(!planned.command().contains("--accept-command"));
        assert!(!planned.command().contains("--yes"));
        assert_eq!(planned.reload(), Some(RELOAD_CLAUDE));
        assert_eq!(planned.program(), omgui_util::exec::resolve(program));
    }
    let install = claude_scoped(ActionKind::Install, "code-review@team", Some("project"), dir.path()).unwrap();
    let settings = dir.path().join(".claude").join("settings.json");
    assert!(install.effects().contains(&format!("Writes enabledPlugins to {}, which is usually committed and shared with your team.", settings.display())));
    assert!(install.effects().iter().any(|line| line.contains("Claude Code at project scope")));
    assert!(install.effects().iter().any(|line| line == "omp and other harnesses are not changed."));
    assert!(install.effects().iter().any(|line| line.contains("another scope is not changed")));
    assert!(install.warnings().iter().any(|line| line.contains("trusted code")));
    assert!(install.warnings().iter().any(|line| line.contains("not what it can do")));
    let user = claude_scoped(ActionKind::Install, "code-review@team", Some("user"), dir.path()).unwrap();
    assert_eq!(user.warnings().len(), 1);
    let local = claude_scoped(ActionKind::Disable, "code-review@team", Some("local"), dir.path()).unwrap();
    assert!(local.effects().iter().any(|line| line.contains("settings.local.json (not committed)")));
}

#[test]
fn claude_preview_rejects_bad_ids_and_scopes() {
    let dir = tempfile::tempdir().unwrap();
    for target in ["", "review", "@team", "review@", "review@team@x", "re view@team", "-review@team", "review@-team", "review/team@x"] {
        assert!(claude_scoped(ActionKind::Install, target, Some("project"), dir.path()).is_err(), "{target}");
    }
    for scope in [None, Some(""), Some("global"), Some("User"), Some("project ")] {
        assert_eq!(claude_scoped(ActionKind::Install, "review@team", scope, dir.path()).unwrap_err(), "Choose user, project or local scope.");
    }
    assert!(claude_scoped(ActionKind::Install, "tool@builtin", Some("project"), dir.path()).unwrap_err().contains("builtin"));
}

#[tokio::test]
async fn output_capture_keeps_reading_after_the_limit() {
    let data = vec![b'x'; OUTPUT_LIMIT as usize + 4096];
    let mut reader: &[u8] = &data;
    let captured = drain(Some(&mut reader)).await;
    assert_eq!(captured.text.len(), OUTPUT_LIMIT as usize);
    assert!(captured.truncated);
    assert!(captured.error.is_none());
}

#[cfg(feature = "omp")]
mod omp_run {
    use super::*;
    use crate::plugins::omp::MarketplacePaths;

    fn paths(dir: &Path) -> MarketplacePaths { MarketplacePaths { base: dir.to_owned(), root: dir.to_owned() } }

    fn run_plan(program: &Path, cwd: &Path) -> Preview {
        preview(Action { harness: "omp".into(), kind: ActionKind::AddMarketplace, target: "owner/repo".into(), scope: None }, program, cwd).unwrap()
    }

    fn registry(dir: &Path) -> String { dir.join("marketplaces.json").to_string_lossy().replace('\\', "/") }

    #[tokio::test]
    async fn a_registered_name_is_the_proof_of_success() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("marketplaces.json"), br#"{"version":1,"marketplaces":[]}"#).unwrap();
        let body = format!("printf '%s' '{{\"version\":1,\"marketplaces\":[{{\"name\":\"team\"}}]}}' > '{}'", registry(dir.path()));
        let program = crate::account_support::fake_program(dir.path(), "fake-omp-add", &body);
        let outcome = run_with(run_plan(&program, dir.path()), Some(paths(dir.path()))).await;
        assert!(outcome.ok, "{}", outcome.summary);
        assert_eq!(outcome.summary, "Added marketplace team.");
        assert_eq!(outcome.code, Some(0));
    }

    #[tokio::test]
    async fn success_without_a_new_marketplace_is_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("marketplaces.json"), br#"{"version":1,"marketplaces":[]}"#).unwrap();
        let program = crate::account_support::fake_program(dir.path(), "fake-omp-noop", "exit 0");
        let outcome = run_with(run_plan(&program, dir.path()), Some(paths(dir.path()))).await;
        assert!(!outcome.ok);
        assert_eq!(outcome.summary, "omp reported success but no new marketplace was registered.");
    }

    #[tokio::test]
    async fn a_nonzero_exit_reports_the_stderr() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("marketplaces.json"), br#"{"version":1,"marketplaces":[]}"#).unwrap();
        let program = crate::account_support::fake_program(dir.path(), "fake-omp-fail", "printf 'boom\\n' >&2\nexit 1");
        let outcome = run_with(run_plan(&program, dir.path()), Some(paths(dir.path()))).await;
        assert!(!outcome.ok);
        assert_eq!(outcome.code, Some(1));
        assert!(outcome.summary.starts_with("omp could not add the marketplace (exit 1)."), "{}", outcome.summary);
        assert!(outcome.summary.contains("boom"));
    }
}

#[cfg(feature = "omp")]
mod omp_scoped_run {
    use super::*;

    /// A fake `omp plugin list --json` that prints one marketplace item per state line.
    const LIST: &str = r#"if [ "$2" = list ]; then
  printf '{"npm":[],"marketplace":['
  first=1
  tab=$(printf '\t')
  if [ -f "@@STATE@@" ]; then
    while IFS="$tab" read -r id scope version updated enabled; do
      [ -z "$id" ] && continue
      [ $first -eq 1 ] || printf ','
      first=0
      printf '{"id":"%s","scope":"%s","entries":[{"scope":"%s","version":"%s","lastUpdated":"%s"' "$id" "$scope" "$scope" "$version" "$updated"
      [ "$enabled" = false ] && printf ',"enabled":false'
      printf '}]}'
    done < "@@STATE@@"
  fi
  printf ']}\n'
  exit 0
fi
"#;

    fn state_path(dir: &Path) -> String { dir.join("state").to_string_lossy().replace('\\', "/") }

    fn fake(dir: &Path, name: &str, state: &str, body: &str) -> std::path::PathBuf {
        std::fs::write(dir.join("state"), state).unwrap();
        let list = LIST.replace("@@STATE@@", &state_path(dir));
        crate::account_support::fake_program(dir, name, &format!("{list}\n{body}"))
    }

    fn plan(kind: ActionKind, scope: &str, program: &Path, cwd: &Path) -> Preview {
        preview(Action { harness: "omp".into(), kind, target: "code-review@team".into(), scope: Some(scope.into()) }, program, cwd).unwrap()
    }

    #[tokio::test]
    async fn install_is_verified_from_the_native_list() {
        let dir = tempfile::tempdir().unwrap();
        let state = "code-review@team\tuser\t1.0.0\t2026-01-01T00:00:00Z\t\n";
        let body = format!(r"printf '%s\tproject\t1.0.1\t2026-01-02T00:00:00Z\t\n' 'code-review@team' >> '{}'", state_path(dir.path()));
        let program = fake(dir.path(), "fake-omp-install", state, &body);
        let outcome = run_with(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
        assert!(outcome.ok, "{}", outcome.summary);
        assert_eq!(outcome.summary, "Installed code-review@team at project scope (1.0.1).");
        assert_eq!(outcome.reload.as_deref(), Some(RELOAD_ACTIVE));
    }

    #[tokio::test]
    async fn exit_zero_without_the_change_is_a_failure_even_when_omp_prints_to_stdout() {
        let dir = tempfile::tempdir().unwrap();
        let state = "code-review@team\tproject\t1.0.0\t2026-01-01T00:00:00Z\t\n";
        let program = fake(dir.path(), "fake-omp-remove", state, "printf '✘ code-review@team is not installed\\n'\nexit 0");
        let outcome = run_with(plan(ActionKind::Remove, "project", &program, dir.path()), None).await;
        assert!(!outcome.ok);
        assert_eq!(outcome.code, Some(0));
        assert_eq!(outcome.summary, "omp reported success but code-review@team is still installed at project scope. ✘ code-review@team is not installed");
    }

    #[tokio::test]
    async fn disable_is_verified_from_the_enabled_flag() {
        let dir = tempfile::tempdir().unwrap();
        let state = "code-review@team\tproject\t1.0.0\t2026-01-01T00:00:00Z\t\n";
        let body = format!(r"printf '%s\tproject\t1.0.0\t2026-01-01T00:00:00Z\tfalse\n' 'code-review@team' > '{}'", state_path(dir.path()));
        let program = fake(dir.path(), "fake-omp-disable", state, &body);
        let outcome = run_with(plan(ActionKind::Disable, "project", &program, dir.path()), None).await;
        assert!(outcome.ok, "{}", outcome.summary);
        assert_eq!(outcome.summary, "Disabled code-review@team at project scope.");
    }

    #[tokio::test]
    async fn a_change_at_the_other_scope_is_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let state = "code-review@team\tuser\t1.0.0\t2026-01-01T00:00:00Z\t\n";
        let body = format!(
            r"printf '%s\tuser\t2.0.0\t2026-01-03T00:00:00Z\t\n' 'code-review@team' > '{path}'
printf '%s\tproject\t1.0.1\t2026-01-02T00:00:00Z\t\n' 'code-review@team' >> '{path}'",
            path = state_path(dir.path())
        );
        let program = fake(dir.path(), "fake-omp-both", state, &body);
        let outcome = run_with(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
        assert!(!outcome.ok);
        assert!(outcome.summary.contains("the other scope changed unexpectedly"), "{}", outcome.summary);
    }

    #[tokio::test]
    async fn a_nonzero_exit_names_the_failed_verb_and_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let program = fake(dir.path(), "fake-omp-lifecycle-fail", "", "printf 'boom\\n' >&2\nexit 1");
        let outcome = run_with(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
        assert!(!outcome.ok);
        assert_eq!(outcome.code, Some(1));
        assert_eq!(outcome.summary, "omp could not install code-review@team (exit 1). boom");
    }

    /// A fake omp whose `plugin list --json` prints `list` verbatim.
    fn scripted(dir: &Path, name: &str, list: &str) -> std::path::PathBuf {
        crate::account_support::fake_program(dir, name, &format!("if [ \"$2\" = list ]; then\nprintf '%s\\n' '{list}'\nexit 0\nfi\nexit 0"))
    }

    #[tokio::test]
    async fn an_unrecognized_list_shape_is_a_failure() {
        for list in [r#"{"npm":[]}"#, r#"{"npm":[],"marketplace":[{"id":"code-review@team","scope":"user"}]}"#] {
            let dir = tempfile::tempdir().unwrap();
            let program = scripted(dir.path(), "fake-omp-shape", list);
            let outcome = run_with(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
            assert!(!outcome.ok, "{list}");
            assert!(outcome.summary.contains("Unrecognized omp plugin list output"), "{}", outcome.summary);
        }
    }

    #[tokio::test]
    async fn disabling_an_already_disabled_plugin_is_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let state = "code-review@team\tproject\t1.0.0\t2026-01-01T00:00:00Z\tfalse\n";
        let program = fake(dir.path(), "fake-omp-noop-disable", state, "exit 0");
        let outcome = run_with(plan(ActionKind::Disable, "project", &program, dir.path()), None).await;
        assert!(!outcome.ok);
        assert!(outcome.summary.contains("still disabled at project scope"), "{}", outcome.summary);
    }

    #[tokio::test]
    async fn updating_a_plugin_that_was_absent_is_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let body = format!(r"printf '%s\tproject\t1.0.1\t2026-01-02T00:00:00Z\t\n' 'code-review@team' > '{}'", state_path(dir.path()));
        let program = fake(dir.path(), "fake-omp-update-absent", "", &body);
        let outcome = run_with(plan(ActionKind::Update, "project", &program, dir.path()), None).await;
        assert!(!outcome.ok);
        assert!(outcome.summary.contains("is still not installed at project scope"), "{}", outcome.summary);
    }

    #[tokio::test]
    async fn duplicate_entries_at_the_verified_scope_are_ambiguous() {
        let dir = tempfile::tempdir().unwrap();
        let state = "code-review@team\tproject\t1.0.0\t2026-01-01T00:00:00Z\t\ncode-review@team\tproject\t1.0.0\t2026-01-01T00:00:00Z\t\n";
        let program = fake(dir.path(), "fake-omp-duplicates", state, "exit 0");
        let outcome = run_with(plan(ActionKind::Disable, "project", &program, dir.path()), None).await;
        assert!(!outcome.ok);
        assert!(outcome.summary.contains("more than once at project scope"), "{}", outcome.summary);
    }

    #[tokio::test]
    async fn truncated_action_output_does_not_replace_native_list_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let body = format!(
            "awk 'BEGIN{{for(i=0;i<1100000;i++)printf \" \"}}'\nprintf 'code-review@team\\tuser\\t1\\tnow\\t\\n' > '{}'",
            state_path(dir.path())
        );
        let program = fake(dir.path(), "fake-omp-verbose", "", &body);
        let outcome = run(plan(ActionKind::Install, "user", &program, dir.path())).await;
        assert!(outcome.ok, "{}", outcome.summary);
        assert_eq!(outcome.summary, "Installed code-review@team at user scope (1). omp's output exceeded 1 MiB and was truncated.");
    }

    #[tokio::test]
    async fn a_truncated_list_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let body = "if [ \"$2\" = list ]; then\n  awk 'BEGIN{for(i=0;i<1100000;i++)printf \" \"}'\n  exit 0\nfi\nexit 0";
        let program = crate::account_support::fake_program(dir.path(), "fake-omp-huge-list", body);
        let outcome = run_with(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
        assert!(!outcome.ok);
        assert!(outcome.summary.contains("more than 1 MiB"), "{}", outcome.summary);
    }
}

#[cfg(feature = "claude")]
mod claude_run {
    use super::*;

    /// A fake `claude plugin list --json` that prints one entry per state line.
    const LIST: &str = r#"if [ "$2" = list ]; then
  printf '['
  first=1
  tab=$(printf '\t')
  if [ -f "@@STATE@@" ]; then
    while IFS="$tab" read -r id scope version updated enabled project; do
      [ -z "$id" ] && continue
      [ $first -eq 1 ] || printf ','
      first=0
      printf '{"id":"%s","scope":"%s","version":"%s","lastUpdated":"%s","enabled":%s' "$id" "$scope" "$version" "$updated" "$enabled"
      [ -n "$project" ] && printf ',"projectPath":"%s"' "$project"
      printf '}'
    done < "@@STATE@@"
  fi
  printf ']\n'
  exit 0
fi
"#;

    fn state_path(dir: &Path) -> String { dir.join("state").to_string_lossy().replace('\\', "/") }

    fn fake(dir: &Path, name: &str, state: &str, body: &str) -> std::path::PathBuf {
        std::fs::write(dir.join("state"), state).unwrap();
        let list = LIST.replace("@@STATE@@", &state_path(dir));
        crate::account_support::fake_program(dir, name, &format!("{list}\n{body}"))
    }

    fn plan(kind: ActionKind, scope: &str, program: &Path, cwd: &Path) -> Preview {
        preview(Action { harness: "claude".into(), kind, target: "code-review@team".into(), scope: Some(scope.into()) }, program, cwd).unwrap()
    }

    /// A shell line printing one Claude Code JSON result.
    fn result(json: &str) -> String { format!("printf '%s\\n' '{json}'") }

    /// A fake claude whose `plugin list --json` prints `list` verbatim.
    fn scripted(dir: &Path, name: &str, list: &str) -> std::path::PathBuf {
        crate::account_support::fake_program(dir, name, &format!("if [ \"$2\" = list ]; then\nprintf '%s\\n' '{list}'\nexit 0\nfi\nexit 0"))
    }

    fn project(dir: &Path) -> String { dir.to_string_lossy().replace('\\', "/") }

    #[tokio::test]
    async fn install_is_verified_from_the_native_list() {
        let dir = tempfile::tempdir().unwrap();
        let project = project(dir.path());
        let state = "code-review@team\tuser\t1.0.0\t2026-01-01T00:00:00Z\ttrue\t\n";
        let body = format!(
            "printf '%s\\tproject\\t1.0.1\\t2026-01-02T00:00:00Z\\ttrue\\t{b}\\n' 'code-review@team' >> '{path}'\n{result}",
            path = state_path(dir.path()),
            result = result(r#"{"command":"install","outcome":"ok","plugin":"code-review@team","scope":"project","message":"ok"}"#),
            b = project
        );
        let program = fake(dir.path(), "fake-claude-install", state, &body);
        let outcome = run_claude(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
        assert!(outcome.ok, "{}", outcome.summary);
        assert_eq!(outcome.summary, "Installed code-review@team for Claude Code at project scope (1.0.1).");
        assert_eq!(outcome.reload.as_deref(), Some(RELOAD_CLAUDE));
    }

    #[tokio::test]
    async fn a_failed_json_outcome_names_the_message_and_code() {
        let dir = tempfile::tempdir().unwrap();
        let body = result(r#"{"command":"install","outcome":"failed","plugin":"code-review@team","scope":"project","message":"Plugin not found","failureCode":"not_found"}"#);
        let program = fake(dir.path(), "fake-claude-failure", "", &body);
        let outcome = run_claude(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
        assert!(!outcome.ok);
        assert_eq!(outcome.summary, "Claude Code could not install code-review@team: Plugin not found (not_found)");
    }

    #[tokio::test]
    async fn structured_refusal_precedes_exit_but_missing_result_does_not() {
        let dir = tempfile::tempdir().unwrap();
        for (name, body, summary) in [
            ("refusal", result(r#"{"outcome":"failed","message":"refused"}"#), "Claude Code could not install code-review@team: refused"),
            ("missing", String::new(), "Claude Code could not install code-review@team (exit 7). detail"),
        ] {
            let program = fake(dir.path(), name, "", &format!("{body}\nprintf 'detail\\n' >&2\nexit 7"));
            let outcome = run_claude(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
            assert!(!outcome.ok);
            assert_eq!(outcome.code, Some(7));
            assert_eq!(outcome.stderr.trim(), "detail");
            assert_eq!(outcome.summary, summary);
        }
    }

    #[tokio::test]
    async fn a_successful_json_outcome_without_the_change_is_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let body = result(r#"{"command":"install","outcome":"ok","plugin":"code-review@team","scope":"project","message":"ok"}"#);
        let program = fake(dir.path(), "fake-claude-unverified", "", &body);
        let outcome = run_claude(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
        assert!(!outcome.ok);
        assert_eq!(outcome.summary, "Claude Code reported success but code-review@team is still not installed at project scope.");
    }

    #[tokio::test]
    async fn disable_is_verified_from_the_scope_settings() {
        let dir = tempfile::tempdir().unwrap();
        let project = project(dir.path());
        let settings = dir.path().join(".claude").join("settings.json");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        let state = format!("code-review@team\tuser\t1.0.0\t2026-01-01T00:00:00Z\ttrue\t\ncode-review@team\tproject\t1.0.0\t2026-01-01T00:00:00Z\ttrue\t{project}\n");
        let body = format!(
            "printf '%s' '{{\"enabledPlugins\":{{\"code-review@team\":false}}}}' > '{settings}'
printf '%s\\tuser\\t1.0.0\\t2026-01-01T00:00:00Z\\tfalse\\t\\ncode-review@team\\tproject\\t1.0.0\\t2026-01-01T00:00:00Z\\tfalse\\t{b}\\n' 'code-review@team' > '{path}'
{result}",
            settings = settings.to_string_lossy().replace('\\', "/"),
            path = state_path(dir.path()),
            result = result(r#"{"command":"disable","outcome":"ok","plugin":"code-review@team","scope":"project","message":"ok"}"#),
            b = project
        );
        let program = fake(dir.path(), "fake-claude-disable", &state, &body);
        let outcome = run_claude(plan(ActionKind::Disable, "project", &program, dir.path()), None).await;
        assert!(outcome.ok, "{}", outcome.summary);
        assert_eq!(outcome.summary, "Disabled code-review@team at project scope.");
    }

    #[tokio::test]
    async fn removing_the_project_copy_leaves_the_user_copy_alone() {
        let dir = tempfile::tempdir().unwrap();
        let project = project(dir.path());
        let state = format!("code-review@team\tuser\t1.0.0\t2026-01-01T00:00:00Z\ttrue\t\ncode-review@team\tproject\t1.0.0\t2026-01-01T00:00:00Z\ttrue\t{project}\n");
        let body = format!(
            "printf '%s\\tuser\\t1.0.0\\t2026-01-01T00:00:00Z\\ttrue\\t\\n' 'code-review@team' > '{path}'
{result}",
            path = state_path(dir.path()),
            result = result(r#"{"command":"uninstall","outcome":"ok","plugin":"code-review@team","scope":"project","message":"ok"}"#)
        );
        let program = fake(dir.path(), "fake-claude-remove", &state, &body);
        let outcome = run_claude(plan(ActionKind::Remove, "project", &program, dir.path()), None).await;
        assert!(outcome.ok, "{}", outcome.summary);
        assert_eq!(outcome.summary, "Removed code-review@team from Claude Code at project scope.");
    }

    #[tokio::test]
    async fn user_scope_disable_is_verified_from_user_settings() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        std::fs::create_dir_all(&config).unwrap();
        let settings = config.join("settings.json");
        std::fs::write(&settings, br#"{"enabledPlugins":{"code-review@team":true}}"#).unwrap();
        let state = "code-review@team\tuser\t1.0.0\t2026-01-01T00:00:00Z\ttrue\t\n";
        let body = format!(
            "printf '%s' '{{\"enabledPlugins\":{{\"code-review@team\":false}}}}' > '{settings}'
printf '%s\\tuser\\t1.0.0\\t2026-01-01T00:00:00Z\\tfalse\\t\\n' 'code-review@team' > '{path}'
{result}",
            settings = settings.to_string_lossy().replace('\\', "/"),
            path = state_path(dir.path()),
            result = result(r#"{"command":"disable","outcome":"ok","plugin":"code-review@team","scope":"user","message":"ok"}"#)
        );
        let program = fake(dir.path(), "fake-claude-user-disable", state, &body);
        let outcome = run_claude(plan(ActionKind::Disable, "user", &program, dir.path()), Some(&config)).await;
        assert!(outcome.ok, "{}", outcome.summary);
        assert_eq!(outcome.summary, "Disabled code-review@team at user scope.");
    }

    #[tokio::test]
    async fn a_change_at_another_scope_is_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let project = project(dir.path());
        let state = "code-review@team\tuser\t1.0.0\t2026-01-01T00:00:00Z\ttrue\t\n";
        let body = format!(
            "printf '%s\\tuser\\t2.0.0\\t2026-01-03T00:00:00Z\\ttrue\\t\\n' 'code-review@team' > '{path}'
printf '%s\\tproject\\t1.0.1\\t2026-01-02T00:00:00Z\\ttrue\\t{b}\\n' 'code-review@team' >> '{path}'
{result}",
            path = state_path(dir.path()),
            result = result(r#"{"command":"install","outcome":"ok","plugin":"code-review@team","scope":"project","message":"ok"}"#),
            b = project
        );
        let program = fake(dir.path(), "fake-claude-both", state, &body);
        let outcome = run_claude(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
        assert!(!outcome.ok);
        assert!(outcome.summary.contains("another scope changed unexpectedly"), "{}", outcome.summary);
    }

    #[tokio::test]
    async fn an_up_to_date_update_is_a_success() {
        let dir = tempfile::tempdir().unwrap();
        let project = project(dir.path());
        let state = format!("code-review@team\tproject\t1.0.0\t2026-01-01T00:00:00Z\ttrue\t{project}\n");
        let body = result(r#"{"command":"update","outcome":"ok","plugin":"code-review@team","scope":"project","message":"ok","updateOutcome":"up_to_date","oldVersion":"1.0.0","newVersion":"1.0.0"}"#);
        let program = fake(dir.path(), "fake-claude-uptodate", &state, &body);
        let outcome = run_claude(plan(ActionKind::Update, "project", &program, dir.path()), None).await;
        assert!(outcome.ok, "{}", outcome.summary);
        assert_eq!(outcome.summary, "Already at the latest version (1.0.0).");
    }

    #[tokio::test]
    async fn lifecycle_preconditions_stop_before_running_claude() {
        let dir = tempfile::tempdir().unwrap();
        let project = project(dir.path());
        let marker = dir.path().join("spawned");
        let body = format!("touch '{}'", marker.to_string_lossy().replace('\\', "/"));
        let settings = dir.path().join(".claude").join("settings.json");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::write(&settings, br#"{"enabledPlugins":{"code-review@team":false}}"#).unwrap();
        let state = format!("code-review@team\tproject\t1.0.0\t2026-01-01T00:00:00Z\tfalse\t{project}\n");
        let program = fake(dir.path(), "fake-claude-noop-disable", &state, &body);
        let outcome = run_claude(plan(ActionKind::Disable, "project", &program, dir.path()), None).await;
        assert!(!outcome.ok);
        assert_eq!(outcome.summary, "code-review@team is already disabled at project scope.");
        assert!(!marker.exists());

        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("spawned");
        let body = format!("touch '{}'", marker.to_string_lossy().replace('\\', "/"));
        let program = fake(dir.path(), "fake-claude-noop-remove", "", &body);
        let outcome = run_claude(plan(ActionKind::Remove, "project", &program, dir.path()), None).await;
        assert!(!outcome.ok);
        assert_eq!(outcome.summary, "code-review@team is not installed at project scope.");
        assert!(!marker.exists());

        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("spawned");
        let body = format!("touch '{}'", marker.to_string_lossy().replace('\\', "/"));
        let program = fake(dir.path(), "fake-claude-noop-enable", "", &body);
        let outcome = run_claude(plan(ActionKind::Enable, "project", &program, dir.path()), None).await;
        assert!(!outcome.ok);
        assert_eq!(outcome.summary, "code-review@team is not installed at project scope.");
        assert!(!marker.exists());
    }

    #[tokio::test]
    async fn a_malformed_list_is_not_read_as_an_empty_one() {
        for list in [
            r#"[{"id":"code-review@team","scope":"project"}]"#,
            r#"[{"id":"code-review@team","scope":"elsewhere","enabled":true}]"#,
            r#"[{"id":"code-review@team","scope":"project","enabled":true}]"#,
            r#"[{"id":"code-review@team","scope":"user","enabled":"yes"}]"#,
            r#"[{"scope":"user","enabled":true}]"#,
            r#"[{}]"#,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let program = scripted(dir.path(), "fake-claude-shape", list);
            let outcome = run_claude(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
            assert!(!outcome.ok, "{list}");
            assert!(outcome.summary.contains("Unrecognized Claude Code plugin list output"), "{list}: {}", outcome.summary);
        }
    }

    #[tokio::test]
    async fn an_update_without_a_change_is_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let project = project(dir.path());
        let state = format!("code-review@team\tproject\t1.0.0\t2026-01-01T00:00:00Z\ttrue\t{project}\n");
        let body = result(r#"{"command":"update","outcome":"ok","plugin":"code-review@team","scope":"project","message":"ok"}"#);
        let program = fake(dir.path(), "fake-claude-nochange", &state, &body);
        let outcome = run_claude(plan(ActionKind::Update, "project", &program, dir.path()), None).await;
        assert!(!outcome.ok);
        assert_eq!(outcome.summary, "Claude Code reported success but code-review@team is still unchanged at project scope.");
    }

    #[tokio::test]
    async fn an_unreadable_result_line_is_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let body = "printf '%s\\n' '{not json'";
        let program = fake(dir.path(), "fake-claude-bad-json", "", body);
        let outcome = run_claude(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
        assert!(!outcome.ok);
        assert!(outcome.summary.contains("result line is unreadable JSON"), "{}", outcome.summary);
    }

    #[tokio::test]
    async fn only_the_last_result_line_is_parsed() {
        let dir = tempfile::tempdir().unwrap();
        let body = "printf '%s\\n' '{\"outcome\":\"ok\",\"updateOutcome\":\"up_to_date\"}'\nprintf '%s\\n' '{still not json'";
        let program = fake(dir.path(), "fake-claude-last-line", "", body);
        let outcome = run_claude(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
        assert!(!outcome.ok);
        assert!(outcome.summary.contains("result line is unreadable JSON"), "{}", outcome.summary);
    }

    #[tokio::test]
    async fn a_truncated_action_output_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let body = "awk 'BEGIN{for(i=0;i<1100000;i++)printf \" \"}'\nexit 0";
        let program = fake(dir.path(), "fake-claude-huge", "", body);
        let outcome = run_claude(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
        assert!(!outcome.ok);
        assert!(outcome.summary.contains("truncated"), "{}", outcome.summary);
    }
}

#[cfg(feature = "codex")]
#[tokio::test]
async fn failed_readback_keeps_the_successful_commands_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let script = r#"
        if [ "$2" = list ]; then
            if [ -f ran ]; then printf '{"installed":[{}]}\n'; else printf '{"installed":[]}\n'; fi
        else
            touch ran
            printf 'added\n'
        fi
    "#;
    let program = crate::account_support::fake_program(dir.path(), "fake-codex-readback", script);
    let action = Action { harness: "codex".into(), kind: ActionKind::Install, target: "review@team".into(), scope: Some("user".into()) };
    let outcome = run(preview(action, &program, dir.path()).unwrap()).await;
    assert!(!outcome.ok);
    assert_eq!(outcome.code, Some(0));
    assert_eq!(outcome.stdout.trim(), "added");
    assert_eq!(outcome.reload.as_deref(), Some(RELOAD_CODEX));
    assert_eq!(outcome.summary, "Codex reported success but Unrecognized Codex plugin list output.");
}

#[cfg(feature = "codex")]
mod codex_run {
    use super::*;

    /// A fake `codex plugin list --json`: a WARNING line, then one row per state line.
    const LIST: &str = r#"if [ "$1" = plugin ] && [ "$2" = list ]; then
  printf 'WARNING: ignoring PATH aliases\n'
  printf '{"installed":['
  first=1
  if [ -f "@@STATE@@" ]; then
    while IFS= read -r id; do
      [ -z "$id" ] && continue
      [ $first -eq 1 ] || printf ','
      first=0
      printf '{"pluginId":"%s","name":"%s","marketplaceName":"team","version":"1.0.0","installed":true,"enabled":true}' "$id" "$id"
    done < "@@STATE@@"
  fi
  printf ']}\n'
  exit 0
fi
"#;

    fn state_path(dir: &Path) -> String { dir.join("state").to_string_lossy().replace('\\', "/") }

    fn fake(dir: &Path, name: &str, state: &str, body: &str) -> std::path::PathBuf {
        std::fs::write(dir.join("state"), state).unwrap();
        let list = LIST.replace("@@STATE@@", &state_path(dir));
        crate::account_support::fake_program(dir, name, &format!("{list}\n{body}"))
    }

    fn plan(kind: ActionKind, scope: &str, program: &Path, cwd: &Path) -> Preview {
        preview(Action { harness: "codex".into(), kind, target: "code-review@team".into(), scope: Some(scope.into()) }, program, cwd).unwrap()
    }

    fn codex_planned(kind: ActionKind, target: &str, scope: Option<&str>, cwd: &Path) -> Result<Preview, String> {
        preview(Action { harness: "codex".into(), kind, target: target.into(), scope: scope.map(str::to_owned) }, Path::new("/opt/codex"), cwd)
    }

    #[test]
    fn catalog_plugins_offer_install_or_remove_and_nothing_else() {
        let row = |installed: Installed, policy: Option<&str>| Plugin {
            id: "review@team".into(),
            name: "review".into(),
            catalog: Some("team".into()),
            install_policy: policy.map(str::to_owned),
            installed,
            ..Plugin::default()
        };
        assert_eq!(capabilities("codex", Some(&row(Installed::No, None))), vec![Capability::Native(ActionKind::Install)]);
        assert_eq!(capabilities("codex", Some(&row(Installed::No, Some("AVAILABLE")))), vec![Capability::Native(ActionKind::Install)]);
        let blocked = capabilities("codex", Some(&row(Installed::No, Some("NOT_AVAILABLE"))));
        assert_eq!(blocked, vec![Capability::Unavailable(ActionKind::Install, "Codex reports this plugin as NOT_AVAILABLE.".into())]);
        for (enabled, toggle) in [(Some(true), ActionKind::Disable), (Some(false), ActionKind::Enable), (None, ActionKind::Disable)] {
            assert_eq!(
                capabilities("codex", Some(&row(Installed::Yes { enabled }, Some("AVAILABLE")))),
                vec![
                    Capability::Native(ActionKind::Remove),
                    Capability::Unavailable(ActionKind::Update, CODEX_UPDATE.into()),
                    Capability::Unavailable(toggle, CODEX_TOGGLE.into()),
                ],
                "{enabled:?}"
            );
        }
    }

    #[test]
    fn preview_builds_the_user_wide_command() {
        let dir = tempfile::tempdir().unwrap();
        let install = codex_planned(ActionKind::Install, "code-review@team", Some("user"), dir.path()).unwrap();
        let expected: Vec<String> = ["plugin", "add", "code-review@team", "--json"].iter().map(|word| word.to_string()).collect();
        assert_eq!(install.args(), expected.as_slice());
        assert_eq!(install.effects()[0], "Installs code-review@team for Codex for your user (every project).");
        assert_eq!(install.effects()[1], "Adds `[plugins.\"code-review@team\"] enabled = true` to Codex's config.toml through the Codex CLI.");
        assert_eq!(install.effects()[2], "omp, Claude Code and other harnesses are not changed.");
        assert_eq!(install.warnings(), [TRUSTED.to_owned(), CODEX_SIGN_IN.to_owned()].as_slice());
        assert_eq!(install.reload(), Some(RELOAD_CODEX));
        assert_eq!(install.program(), omgui_util::exec::resolve(Path::new("/opt/codex")));

        let remove = codex_planned(ActionKind::Remove, "code-review@team", Some("user"), dir.path()).unwrap();
        let expected: Vec<String> = ["plugin", "remove", "code-review@team", "--json"].iter().map(|word| word.to_string()).collect();
        assert_eq!(remove.args(), expected.as_slice());
        assert_eq!(remove.effects(), ["Uninstalls code-review@team from Codex and removes its local cache.".to_owned()].as_slice());
        assert!(remove.warnings().is_empty());
    }

    #[test]
    fn preview_refuses_anything_but_user_scope_and_bad_ids() {
        let dir = tempfile::tempdir().unwrap();
        for scope in [None, Some(""), Some("project"), Some("local"), Some("User")] {
            assert_eq!(codex_planned(ActionKind::Install, "review@team", scope, dir.path()).unwrap_err(), CODEX_SCOPE, "{scope:?}");
        }
        for target in ["", "review", "@team", "review@", "review@team@x", "re view@team", "-review@team", "review@-team", "review/team@x"] {
            assert!(codex_planned(ActionKind::Install, target, Some("user"), dir.path()).is_err(), "{target}");
        }
        assert!(codex_planned(ActionKind::Update, "review@team", Some("user"), dir.path()).is_err());
        assert!(codex_planned(ActionKind::Enable, "review@team", Some("user"), dir.path()).is_err());
        assert!(codex_planned(ActionKind::Disable, "review@team", Some("user"), dir.path()).is_err());
    }

    #[tokio::test]
    async fn install_is_verified_despite_a_warning_line_before_the_json() {
        let dir = tempfile::tempdir().unwrap();
        let body = format!("printf '%s\\n' 'code-review@team' >> '{}'", state_path(dir.path()));
        let program = fake(dir.path(), "fake-codex-add", "", &body);
        let outcome = run_codex(plan(ActionKind::Install, "user", &program, dir.path())).await;
        assert!(outcome.ok, "{}", outcome.summary);
        assert_eq!(outcome.summary, "Installed code-review@team for Codex (1.0.0).");
        assert_eq!(outcome.reload.as_deref(), Some(RELOAD_CODEX));
    }

    #[tokio::test]
    async fn remove_is_verified_from_the_same_list() {
        let dir = tempfile::tempdir().unwrap();
        let body = format!(": > '{}'", state_path(dir.path()));
        let program = fake(dir.path(), "fake-codex-remove", "code-review@team\n", &body);
        let outcome = run_codex(plan(ActionKind::Remove, "user", &program, dir.path())).await;
        assert!(outcome.ok, "{}", outcome.summary);
        assert_eq!(outcome.summary, "Removed code-review@team from Codex.");
    }

    #[tokio::test]
    async fn removing_an_absent_plugin_stops_before_running_codex() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("spawned");
        let body = format!("touch '{}'", marker.to_string_lossy().replace('\\', "/"));
        let program = fake(dir.path(), "fake-codex-noop-remove", "", &body);
        let outcome = run_codex(plan(ActionKind::Remove, "user", &program, dir.path())).await;
        assert!(!outcome.ok);
        assert_eq!(outcome.summary, "code-review@team is not installed in Codex.");
        assert!(!marker.exists());
    }

    #[tokio::test]
    async fn installing_an_installed_plugin_stops_before_running_codex() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("spawned");
        let body = format!("touch '{}'", marker.to_string_lossy().replace('\\', "/"));
        let program = fake(dir.path(), "fake-codex-noop-add", "code-review@team\n", &body);
        let outcome = run_codex(plan(ActionKind::Install, "user", &program, dir.path())).await;
        assert!(!outcome.ok);
        assert_eq!(outcome.summary, "code-review@team is already installed in Codex.");
        assert!(!marker.exists());
    }

    #[tokio::test]
    async fn success_without_the_plugin_in_the_list_is_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let body = "printf '{\"pluginId\":\"code-review@team\"}\\n'\nexit 0";
        let program = fake(dir.path(), "fake-codex-unverified", "", body);
        let outcome = run_codex(plan(ActionKind::Install, "user", &program, dir.path())).await;
        assert!(!outcome.ok);
        assert_eq!(outcome.code, Some(0));
        assert_eq!(outcome.summary, "Codex reported success but code-review@team was not installed.");
    }

    #[tokio::test]
    async fn a_missing_plugin_exit_names_the_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let body = "printf 'Error: plugin `nope` was not found in marketplace `omgui-test`\\n' >&2\nexit 1";
        let program = fake(dir.path(), "fake-codex-missing", "", body);
        let outcome = run_codex(plan(ActionKind::Install, "user", &program, dir.path())).await;
        assert!(!outcome.ok);
        assert_eq!(outcome.code, Some(1));
        assert_eq!(outcome.summary, "Codex could not add code-review@team (exit 1). Error: plugin `nope` was not found in marketplace `omgui-test`");
    }

    #[tokio::test]
    async fn an_unrecognized_list_is_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let body = "if [ \"$2\" = list ]; then\nprintf '%s\\n' '{\"available\":[]}'\nexit 0\nfi\nexit 0";
        let program = crate::account_support::fake_program(dir.path(), "fake-codex-shape", body);
        let outcome = run_codex(plan(ActionKind::Install, "user", &program, dir.path())).await;
        assert!(!outcome.ok);
        assert_eq!(outcome.summary, "Not run: Unrecognized Codex plugin list output.");
    }

    #[tokio::test]
    async fn a_truncated_list_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let body = "if [ \"$2\" = list ]; then\n  awk 'BEGIN{for(i=0;i<1100000;i++)printf \" \"}'\n  exit 0\nfi\nexit 0";
        let program = crate::account_support::fake_program(dir.path(), "fake-codex-huge", body);
        let outcome = run_codex(plan(ActionKind::Install, "user", &program, dir.path())).await;
        assert!(!outcome.ok);
        assert_eq!(outcome.summary, "Not run: `codex plugin list --json` printed more than 1 MiB of output.");
    }

    #[tokio::test]
    async fn one_malformed_installed_row_rejects_the_snapshot() {
        for list in [
            r#"{"installed":[{"pluginId":5,"installed":true}]}"#,
            r#"{"installed":[{"pluginId":"code-review@team"}]}"#,
            r#"{"installed":[{"pluginId":"code-review@team","installed":"yes"}]}"#,
            r#"{"installed":[{"pluginId":"","installed":true}]}"#,
            r#"{"installed":[{"pluginId":"code-review@team","installed":true},{"name":"other","installed":true}]}"#,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let script = format!("if [ \"$2\" = list ]; then\nprintf '%s\\n' '{list}'\nexit 0\nfi\nexit 0");
            let program = crate::account_support::fake_program(dir.path(), "fake-codex-malformed", &script);
            let outcome = run_codex(plan(ActionKind::Install, "user", &program, dir.path())).await;
            assert!(!outcome.ok, "{list}");
            assert_eq!(outcome.summary, "Not run: Unrecognized Codex plugin list output.", "{list}");
        }
    }

    #[tokio::test]
    async fn trailing_junk_after_the_json_is_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let body = "if [ \"$2\" = list ]; then\nprintf '%s\\n' '{\"installed\":[]}'\nprintf 'WARNING: after\\n'\nexit 0\nfi\nexit 0";
        let program = crate::account_support::fake_program(dir.path(), "fake-codex-trailing", body);
        let outcome = run_codex(plan(ActionKind::Install, "user", &program, dir.path())).await;
        assert!(!outcome.ok);
        assert!(outcome.summary.starts_with("Not run: `codex plugin list --json` printed unreadable JSON: "), "{}", outcome.summary);
    }

    #[tokio::test]
    async fn a_row_codex_reports_as_not_installed_counts_as_absent() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("spawned");
        let list = r#"{"installed":[{"pluginId":"code-review@team","installed":false}]}"#;
        let body = format!("touch '{}'", marker.to_string_lossy().replace('\\', "/"));
        let script = format!("if [ \"$2\" = list ]; then\nprintf '%s\\n' '{list}'\nexit 0\nfi\n{body}");
        let program = crate::account_support::fake_program(dir.path(), "fake-codex-not-installed", &script);
        let outcome = run_codex(plan(ActionKind::Remove, "user", &program, dir.path())).await;
        assert!(!outcome.ok);
        assert_eq!(outcome.summary, "code-review@team is not installed in Codex.");
        assert!(!marker.exists());
    }

    #[tokio::test]
    async fn an_install_is_allowed_over_a_row_codex_reports_as_not_installed() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state.json");
        std::fs::write(&state, r#"{"installed":[{"pluginId":"code-review@team","installed":false}]}"#).unwrap();
        let after = dir.path().join("after.json");
        std::fs::write(&after, r#"{"installed":[{"pluginId":"code-review@team","name":"code-review","marketplaceName":"team","version":"1.0.1","installed":true}]}"#).unwrap();
        let (state, after) = (state.to_string_lossy().replace('\\', "/"), after.to_string_lossy().replace('\\', "/"));
        let program = crate::account_support::fake_program(
            dir.path(),
            "fake-codex-readd",
            &format!("if [ \"$2\" = list ]; then\ncat '{state}'\nprintf '\\n'\nexit 0\nfi\ncat '{after}' > '{state}'"),
        );
        let outcome = run_codex(plan(ActionKind::Install, "user", &program, dir.path())).await;
        assert!(outcome.ok, "{}", outcome.summary);
        assert_eq!(outcome.summary, "Installed code-review@team for Codex (1.0.1).");
    }

    #[test]
    fn the_install_policy_gate_applies_before_any_handoff() {
        let blocked = |id: &str| Plugin { id: id.into(), name: "review".into(), install_policy: Some("NOT_AVAILABLE".into()), ..Plugin::default() };
        let unavailable = vec![Capability::Unavailable(ActionKind::Install, "Codex reports this plugin as NOT_AVAILABLE.".into())];
        assert_eq!(capabilities("codex", Some(&blocked("review@team"))), unavailable);
        assert_eq!(capabilities("codex", Some(&blocked("review@builtin"))), unavailable);
        let handoff = Plugin { id: "review@team".into(), name: "review".into(), ..Plugin::default() };
        assert_eq!(
            capabilities("codex", Some(&handoff)),
            vec![Capability::Handoff(ActionKind::Install, "Run `codex plugin add review@team` in a terminal, then Refresh.".into())]
        );
    }
}
