//! Antigravity's local plugin manager. The web catalog is browsed outside OMGUI.
use super::{Action, ActionKind, Capability, Installed, LIST_TIMEOUT, Outcome, Plugin, Preview, TIMEOUT, TRUSTED, execute_native, outcome_of};
use crate::plugins::{Component, ComponentKind, Details, Listing, Source};
use serde::Deserialize;
use std::{collections::BTreeSet, path::{Path, PathBuf}};

pub(super) const ID: &str = "antigravity";
const GOOGLE: &str = "antigravity-plugins-official";
const PARTNERS: &str = "antigravity-plugins-partners";
const HANDOFF: &str = "Open Antigravity's /plugin manager for setup or sign-in, then Refresh.";
const ACP: &str = "Check a new Antigravity chat for the plugin. The native inventory does not report what ACP loaded.";

fn publisher(catalog: &str) -> Option<&'static str> {
    match catalog { GOOGLE => Some("Google catalog"), PARTNERS => Some("Partner catalog"), _ => None }
}

fn name_ok(name: &str) -> bool {
    name.len() <= 128 && name.split('-').all(|part| !part.is_empty() && part.bytes().all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit()))
}

fn catalog_id(id: &str) -> Option<(&str, &str, &'static str)> {
    let (name, catalog) = id.split_once('@')?;
    name_ok(name).then_some((name, catalog, publisher(catalog)?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    name: String,
    enabled: bool,
    path: PathBuf,
    version: Option<String>,
    source: Option<String>,
    marketplace: Option<String>,
    #[serde(default)] skills: Vec<String>,
    #[serde(default)] agents: Vec<String>,
    #[serde(default)] rules: Vec<String>,
    #[serde(default)] mcp_servers: Vec<String>,
    #[serde(default)] hooks: Vec<String>,
}

fn parse(stdout: &str) -> Result<Vec<Plugin>, String> {
    let rows: Vec<Row> = serde_json::from_str(stdout).map_err(|_| "agy returned an unreadable plugin inventory.".to_owned())?;
    let mut names = BTreeSet::new();
    rows.into_iter().map(|row| {
        if row.name.trim().is_empty() || !row.path.is_absolute() || !names.insert(row.name.to_ascii_lowercase()) {
            return Err("agy returned missing or ambiguous plugin identities.".into());
        }
        let catalog = row.marketplace.or_else(|| row.source.as_ref().filter(|source| publisher(source).is_some()).cloned());
        let warnings = if row.hooks.is_empty() { Vec::new() } else { vec!["Runs hooks: actions can execute automatically on Antigravity events.".into()] };
        let components = [(ComponentKind::Skill, row.skills), (ComponentKind::Agent, row.agents), (ComponentKind::Rule, row.rules),
            (ComponentKind::McpServer, row.mcp_servers), (ComponentKind::Hook, row.hooks)]
            .into_iter().flat_map(|(kind, names)| names.into_iter().map(move |name| Component { kind, name })).collect();
        let details = Details {
            components: Ok(components), facts: vec![("ACP status", "Not reported by agy".into()), ("Configuration", HANDOFF.into())], warnings,
        };
        Ok(Plugin {
            id: row.name.clone(), name: row.name, scope: Some("user".into()), installed: Installed::Yes { enabled: Some(row.enabled) },
            version: row.version, local: Some(row.path), source: row.source.map(Source::Other), catalog,
            native_details: Some(details), ..Plugin::default()
        })
    }).collect()
}

async fn list(program: &Path, cwd: &Path) -> Result<Vec<Plugin>, String> {
    let args = ["plugin".into(), "list".into(), "--json".into()];
    let result = execute_native(program, &args, cwd, LIST_TIMEOUT, true).await;
    match (result.error, result.timed_out, result.stdout_truncated, result.code) {
        (Some(error), _, _, _) => Err(format!("Could not run agy: {error}")),
        (_, true, _, _) => Err("Antigravity plugin inventory timed out.".into()),
        (_, _, true, _) => Err("Antigravity plugin inventory exceeded 1 MiB.".into()),
        (_, _, _, Some(0)) => parse(&result.stdout),
        (_, _, _, code) => Err(format!("agy plugin list --json failed (exit {}). {HANDOFF}", code.map_or_else(|| "unknown".into(), |n| n.to_string()))),
    }
}

pub(in crate::plugins) fn executable(program: &Path) -> Result<PathBuf, String> {
    omgui_util::exec::which(program).and_then(|path| omgui_util::fs::canonicalize(path).ok())
        .ok_or_else(|| "Cannot locate the configured agy executable. Install Antigravity or check its executable setting, then Refresh.".into())
}

pub(in crate::plugins) async fn installed(program: &Path, cwd: &Path) -> Listing {
    let program = match executable(program) { Ok(path) => path, Err(message) => return Listing::noticed(message) };
    match list(&program, cwd).await {
        Ok(rows) => Listing { rows, notices: Vec::new() },
        Err(message) => Listing::noticed(message),
    }
}

pub(super) fn capabilities(plugin: &Plugin) -> Vec<Capability> {
    let Installed::Yes { enabled } = plugin.installed else { return Vec::new() };
    if !name_ok(&plugin.id) || plugin.local.is_none() { return vec![Capability::Handoff(ActionKind::Remove, HANDOFF.into())] }
    let mut actions = vec![Capability::Native(ActionKind::Remove)];
    if let Some(enabled) = enabled { actions.push(Capability::Native(if enabled { ActionKind::Disable } else { ActionKind::Enable })); }
    actions.push(Capability::Unavailable(ActionKind::Update, "agy has no plugin update command. Check the native Marketplace.".into()));
    actions
}

pub(super) fn preview(action: Action, program: &Path, cwd: &Path) -> Result<Preview, String> {
    if action.scope.as_deref() != Some("user") { return Err("Antigravity plugins apply to your user profile, not one project.".into()) }
    let id = &action.target;
    let (verb, effect) = match action.kind {
        ActionKind::Install => {
            let (_, _, catalog) = catalog_id(id).ok_or_else(|| format!("Enter an exact catalog ID: name@{GOOGLE} or name@{PARTNERS}."))?;
            ("install", format!("Installs {id} from the {catalog} for your Antigravity profile (every project)."))
        }
        ActionKind::Remove if name_ok(id) => ("uninstall", format!("Uninstalls {id} from your Antigravity profile (every project).")),
        ActionKind::Enable if name_ok(id) => ("enable", format!("Enables {id} for your Antigravity profile (every project).")),
        ActionKind::Disable if name_ok(id) => ("disable", format!("Disables {id} for your Antigravity profile without uninstalling it.")),
        _ => return Err(format!("{} cannot be run for this Antigravity plugin. {HANDOFF}", action.kind.label())),
    };
    let warnings = if matches!(action.kind, ActionKind::Install | ActionKind::Enable) { vec![TRUSTED.into(), HANDOFF.into()] } else { Vec::new() };
    Ok(Preview { args: vec!["plugin".into(), verb.into(), id.clone()], action, program: executable(program)?,
        cwd: cwd.to_owned(), effects: vec![effect], warnings, reload: Some(ACP.into()), expected: None })
}

fn same_plugin(a: &Plugin, b: &Plugin) -> bool {
    a.id == b.id && a.local == b.local && a.version == b.version && a.catalog == b.catalog && a.source == b.source
        && a.native_details == b.native_details
}

pub(super) async fn run(preview: Preview) -> Outcome {
    let mut outcome = outcome_of(&preview);
    let action = preview.action();
    let kind = action.kind;
    let requested = catalog_id(&action.target);
    let name = requested.map_or(action.target.as_str(), |(name, _, _)| name);
    let before = match list(preview.program(), preview.cwd()).await {
        Ok(rows) => rows.into_iter().find(|row| row.id.eq_ignore_ascii_case(name)),
        Err(message) => { outcome.summary = format!("Not run: {message}"); return outcome }
    };
    let toggle = match kind { ActionKind::Enable => Some(true), ActionKind::Disable => Some(false), _ => None };
    let allowed = if kind == ActionKind::Install { before.is_none() } else {
        before.as_ref().zip(preview.expected.as_deref()).is_some_and(|(actual, selected)| {
            same_plugin(actual, selected) && actual.installed == selected.installed
                && toggle.is_none_or(|enabled| actual.installed == Installed::Yes { enabled: Some(!enabled) })
        })
    };
    if !allowed {
        outcome.summary = "Not run: the plugin name is already installed or the selected installation changed. Refresh and try again.".into();
        return outcome;
    }
    let result = execute_native(preview.program(), preview.args(), preview.cwd(), TIMEOUT, true).await;
    outcome.code = result.code;
    if result.error.is_some() || result.timed_out || outcome.code != Some(0) {
        outcome.summary = format!("agy did not complete the plugin action. {HANDOFF}");
        return outcome;
    }
    let after = match list(preview.program(), preview.cwd()).await {
        Ok(rows) => rows.into_iter().find(|row| row.id.eq_ignore_ascii_case(name)),
        Err(message) => { outcome.summary = format!("Action not verified: {message}"); return outcome }
    };
    outcome.ok = match (kind, after.as_ref()) {
        (ActionKind::Install, Some(row)) => requested.is_some_and(|(name, catalog, _)| {
            row.id == name && row.catalog.as_deref().is_none_or(|reported| reported == catalog)
        }),
        (ActionKind::Remove, None) => true,
        (ActionKind::Enable | ActionKind::Disable, Some(row)) => before.as_ref().is_some_and(|previous| same_plugin(previous, row))
            && row.installed == Installed::Yes { enabled: toggle },
        _ => false,
    };
    outcome.summary = if !outcome.ok { format!("agy reported success, but its inventory does not show the requested change. {HANDOFF}") }
        else if kind == ActionKind::Install && after.is_some_and(|row| row.catalog.is_none()) { format!("{name} is installed. agy did not report its catalog or ACP status.") }
        else { format!("{} verified in the Antigravity profile for {name}.", kind.label()) };
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(kind: ActionKind, id: &str) -> Action { Action { harness: ID.into(), kind, target: id.into(), scope: Some("user".into()) } }

    #[test]
    fn agy_only_accepts_qualified_official_or_partner_catalog_ids() {
        let dir = tempfile::tempdir().unwrap();
        let program = crate::account_support::fake_program(dir.path(), "fake-agy", "exit 1");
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
            let program = crate::account_support::fake_program(dir.path(), "fake-agy", &format!(r#"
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
            let program = crate::account_support::fake_program(dir.path(), "fake-agy", &format!(r#"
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
}
