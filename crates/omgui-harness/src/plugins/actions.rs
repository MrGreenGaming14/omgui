//! Native plugin actions: what OMGUI can run, how it is planned, and how it is verified afterwards.

use super::{Action, ActionKind, Capability, Installed, Outcome, Plugin, Preview};
use std::path::{Component, Path};
use std::time::Duration;

#[cfg(feature = "acp")]
pub(super) mod agy;

const TIMEOUT: Duration = Duration::from_secs(120);
#[cfg(any(feature = "omp", feature = "claude", feature = "codex", feature = "acp"))]
const LIST_TIMEOUT: Duration = Duration::from_secs(30);
const OUTPUT_LIMIT: u64 = 1024 * 1024;
const TRUSTED: &str = "Plugins are trusted code: they can run commands, read files and use the network with your permissions.";
const RELOAD_ACTIVE: &str = "Run /reload-plugins in open omp sessions. Restart omp if the plugin adds hooks, tools or extensions.";
const RELOAD_RESTART: &str = "Running omp sessions keep the plugin until they restart.";
const RELOAD_CLAUDE: &str = "Restart Claude Code sessions to load the change.";
const RELOAD_CODEX: &str = "Start a new Codex session to load the change.";
const CODEX_SCOPE: &str = "Codex plugins are installed for your user only.";
const CODEX_UPDATE: &str = "Codex has no plugin update command. Remove and reinstall the plugin to get a newer version.";
const CODEX_TOGGLE: &str = "Codex has no command to turn a plugin on or off. Remove it, or use the Codex app.";
const CODEX_SIGN_IN: &str = "Codex may ask you to sign in to this plugin's service the first time it is used.";

pub fn capabilities(harness: &str, plugin: Option<&Plugin>) -> Vec<Capability> {
    #[cfg(feature = "opencode")]
    if harness == crate::opencode::HARNESS { return super::opencode::capabilities(plugin) }
    let Some(plugin) = plugin else {
        return match harness {
            "omp" => vec![Capability::Native(ActionKind::AddMarketplace)],
            "claude" => vec![Capability::Handoff(ActionKind::AddMarketplace, "Run `claude plugin marketplace add <source>` in a terminal, then Refresh.".into())],
            "codex" => vec![Capability::Unavailable(ActionKind::AddMarketplace, "Codex marketplace plugins are configured with the Codex CLI, not OMGUI.".into())],
            _ => Vec::new(),
        };
    };
    let (installed, enabled) = match plugin.installed {
        Installed::Yes { enabled } => (true, enabled),
        Installed::No => (false, None),
        Installed::Configured => return Vec::new(),
    };
    #[cfg(feature = "acp")]
    if harness == agy::ID { return agy::capabilities(plugin) }
    // Codex has no scopes, no update command and no way to turn a plugin on or off.
    if harness == "codex" {
        return codex_capabilities(plugin, installed, enabled);
    }
    let id = &plugin.id;
    if plugin.catalog.is_some() && !id.ends_with("@builtin") && matches!(harness, "omp" | "claude") {
        return if installed {
            let mut actions = vec![Capability::Native(ActionKind::Update), Capability::Native(ActionKind::Remove)];
            match (harness, enabled) {
                ("claude", Some(true)) => actions.push(Capability::Native(ActionKind::Disable)),
                ("claude", Some(false)) => actions.push(Capability::Native(ActionKind::Enable)),
                ("claude", None) => {}
                _ => actions.push(Capability::Native(if enabled == Some(false) { ActionKind::Enable } else { ActionKind::Disable })),
            }
            actions
        } else {
            vec![Capability::Native(ActionKind::Install)]
        };
    }
    if installed {
        let mut actions = Vec::new();
        match harness {
            "omp" => {
                let scoped = |command: &str| match plugin.scope.as_deref() {
                    Some(scope) => format!("{command} {id} --scope {scope}"),
                    None => format!("{command} {id}"),
                };
                actions.push(handoff(ActionKind::Update, scoped("omp plugin upgrade")));
                actions.push(handoff(ActionKind::Remove, scoped("omp plugin uninstall")));
                match enabled {
                    Some(true) => actions.push(handoff(ActionKind::Disable, scoped("omp plugin disable"))),
                    Some(false) => actions.push(handoff(ActionKind::Enable, scoped("omp plugin enable"))),
                    None => {}
                }
            }
            "claude" => {
                actions.push(handoff(ActionKind::Update, format!("claude plugin update {id}")));
                actions.push(handoff(ActionKind::Remove, format!("claude plugin uninstall {id}")));
                match enabled {
                    Some(true) => actions.push(handoff(ActionKind::Disable, format!("claude plugin disable {id}"))),
                    Some(false) => actions.push(handoff(ActionKind::Enable, format!("claude plugin enable {id}"))),
                    None => {}
                }
            }
            _ => actions.push(Capability::Unavailable(ActionKind::Remove, format!("OMGUI cannot manage {harness} plugins."))),
        }
        actions
    } else {
        match harness {
            "omp" => vec![handoff(ActionKind::Install, match plugin.scope.as_deref() {
                Some(scope) => format!("omp plugin install {id} --scope {scope}"),
                None => format!("omp plugin install {id}"),
            })],
            "claude" => vec![handoff(ActionKind::Install, format!("claude plugin install {id}"))],
            _ => vec![Capability::Unavailable(ActionKind::Install, format!("OMGUI cannot manage {harness} plugins."))],
        }
    }
}

fn handoff(kind: ActionKind, command: String) -> Capability {
    Capability::Handoff(kind, format!("Run `{command}` in a terminal, then Refresh."))
}

/// Codex installs into `$CODEX_HOME` only, cannot update a plugin, and cannot turn one on or off.
fn codex_capabilities(plugin: &Plugin, installed: bool, enabled: Option<bool>) -> Vec<Capability> {
    if installed {
        return vec![
            Capability::Native(ActionKind::Remove),
            Capability::Unavailable(ActionKind::Update, CODEX_UPDATE.into()),
            Capability::Unavailable(codex_toggle(enabled), CODEX_TOGGLE.into()),
        ];
    }
    if let Some(policy) = plugin.install_policy.as_deref().filter(|policy| *policy != "AVAILABLE") {
        return vec![Capability::Unavailable(ActionKind::Install, format!("Codex reports this plugin as {policy}."))];
    }
    if plugin.catalog.is_some() && !plugin.id.ends_with("@builtin") {
        return vec![Capability::Native(ActionKind::Install)];
    }
    vec![handoff(ActionKind::Install, format!("codex plugin add {}", plugin.id))]
}

/// The on/off action a user would reach for, so its refusal is the relevant one.
fn codex_toggle(enabled: Option<bool>) -> ActionKind {
    if enabled == Some(false) { ActionKind::Enable } else { ActionKind::Disable }
}

/// `name@marketplace`, the id omp's plugin commands take.
fn plugin_id(raw: &str) -> Result<String, String> {
    let valid = |part: &str| !part.is_empty() && !part.starts_with('-')
        && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte));
    match raw.split_once('@') {
        Some((name, marketplace)) if valid(name) && valid(marketplace) => Ok(raw.to_owned()),
        _ => Err(format!("`{raw}` is not a plugin id. Use name@marketplace.")),
    }
}

/// The omp command word for a lifecycle action.
fn verb(kind: ActionKind) -> &'static str {
    match kind {
        ActionKind::Install => "install",
        ActionKind::Update => "upgrade",
        ActionKind::Remove => "uninstall",
        ActionKind::Enable => "enable",
        ActionKind::Disable => "disable",
        ActionKind::AddMarketplace => "marketplace add",
    }
}

/// How a plugin entry reads in omp's own list, for a failure summary.
#[cfg(feature = "omp")]
fn observed(entry: Option<&serde_json::Value>) -> &'static str {
    match entry {
        None => "not installed",
        Some(entry) if enabled(entry) == Some(false) => "disabled",
        Some(_) => "enabled",
    }
}

/// The Claude Code command word for a lifecycle action.
fn claude_verb(kind: ActionKind) -> &'static str {
    match kind {
        ActionKind::Install => "install",
        ActionKind::Update => "update",
        ActionKind::Remove => "uninstall",
        ActionKind::Enable => "enable",
        ActionKind::Disable => "disable",
        ActionKind::AddMarketplace => "marketplace add",
    }
}

/// The settings file Claude Code writes `enabledPlugins` into for a scope.
fn claude_settings(scope: &str, cwd: &Path) -> String {
    match scope {
        "project" => format!(
            "Writes enabledPlugins to {}, which is usually committed and shared with your team.",
            cwd.join(".claude").join("settings.json").display()
        ),
        "local" => format!("Writes enabledPlugins to {} (not committed).", cwd.join(".claude").join("settings.local.json").display()),
        _ => "Writes enabledPlugins to Claude Code's user settings.json.".into(),
    }
}

pub fn preview(action: Action, program: &Path, cwd: &Path) -> Result<Preview, String> {
    let (harness, kind) = (action.harness.clone(), action.kind);
    match (harness.as_str(), kind) {
        #[cfg(feature = "opencode")]
        ("opencode", _) => super::opencode::preview(action, program, cwd, None, TRUSTED),
        #[cfg(feature = "acp")]
        (agy::ID, _) => agy::preview(action, program, cwd),
        ("omp", ActionKind::AddMarketplace) => {
            let source = marketplace_source(&action.target, cwd)?;
            Ok(Preview {
                action,
                program: omgui_util::exec::resolve(program),
                args: vec!["plugin".into(), "marketplace".into(), "add".into(), source.clone()],
                cwd: cwd.to_owned(),
                effects: vec![
                    format!("Registers marketplace {source} for omp (user profile {}).", profile()),
                    "Fetches its catalog. Installs nothing.".into(),
                    "Claude Code and other harnesses are not changed.".into(),
                ],
                warnings: vec!["Catalogs you add can point at third-party code; install only from publishers you trust.".into()],
                reload: None,
                expected: None,
                #[cfg(feature = "opencode")]
                opencode_edit: None,
            })
        }
        ("omp", kind @ (ActionKind::Install | ActionKind::Update | ActionKind::Remove | ActionKind::Enable | ActionKind::Disable)) => {
            let id = plugin_id(&action.target)?;
            let scope = match action.scope.as_deref() {
                Some(scope @ ("user" | "project")) => scope.to_owned(),
                _ => return Err("Choose user or project scope.".into()),
            };
            let mut effects = Vec::new();
            match kind {
                ActionKind::Install => {
                    let at = if scope == "project" {
                        format!("project scope (this workspace: {}).", cwd.display())
                    } else {
                        "user scope (every project).".to_owned()
                    };
                    effects.push(format!("Installs {id} for omp at {at}"));
                    effects.push("Claude Code and other harnesses are not changed.".into());
                    effects.push(format!("A copy of {id} at the other scope is not changed."));
                }
                ActionKind::Update => effects.push(format!("Reinstalls {id} at {scope} scope from its catalog.")),
                ActionKind::Remove => effects.push(format!("Removes {id} from omp at {scope} scope.")),
                ActionKind::Enable => effects.push(format!("Turns {id} on at {scope} scope without removing it.")),
                ActionKind::Disable => effects.push(format!("Turns {id} off at {scope} scope without removing it.")),
                ActionKind::AddMarketplace => unreachable!(),
            }
            let mut warnings = Vec::new();
            if matches!(kind, ActionKind::Install | ActionKind::Update) {
                warnings.push(TRUSTED.into());
                if scope == "project" {
                    warnings.push("Project scope controls where the plugin loads, not what it can do.".into());
                }
            }
            let reload = match kind {
                ActionKind::Install | ActionKind::Update | ActionKind::Enable => RELOAD_ACTIVE,
                ActionKind::Remove | ActionKind::Disable => RELOAD_RESTART,
                ActionKind::AddMarketplace => unreachable!(),
            };
            Ok(Preview {
                action,
                program: omgui_util::exec::resolve(program),
                args: vec!["plugin".into(), verb(kind).into(), id, "--scope".into(), scope],
                cwd: cwd.to_owned(),
                effects,
                warnings,
                reload: Some(reload.into()),
                expected: None,
                #[cfg(feature = "opencode")]
                opencode_edit: None,
            })
        }
        ("claude", kind @ (ActionKind::Install | ActionKind::Update | ActionKind::Remove | ActionKind::Enable | ActionKind::Disable)) => {
            let id = plugin_id(&action.target)?;
            if id.ends_with("@builtin") {
                return Err(format!("{id} is a builtin Claude Code plugin; there is no marketplace copy to act on."));
            }
            let scope = match action.scope.as_deref() {
                Some(scope @ ("user" | "project" | "local")) => scope.to_owned(),
                _ => return Err("Choose user, project or local scope.".into()),
            };
            let mut effects = Vec::new();
            match kind {
                ActionKind::Install => {
                    let at = match scope.as_str() {
                        "project" => format!("project scope (this workspace: {}).", cwd.display()),
                        "local" => format!("local scope (this workspace only: {}).", cwd.display()),
                        _ => "user scope (every project).".to_owned(),
                    };
                    effects.push(format!("Installs {id} for Claude Code at {at}"));
                    effects.push(claude_settings(&scope, cwd));
                }
                ActionKind::Update => effects.push(format!("Reinstalls {id} at {scope} scope from its catalog.")),
                ActionKind::Remove => effects.push(format!("Removes {id} from Claude Code at {scope} scope.")),
                ActionKind::Enable => {
                    effects.push(format!("Turns {id} on at {scope} scope without removing it."));
                    effects.push(claude_settings(&scope, cwd));
                }
                ActionKind::Disable => {
                    effects.push(format!("Turns {id} off at {scope} scope without removing it."));
                    effects.push(claude_settings(&scope, cwd));
                }
                ActionKind::AddMarketplace => unreachable!(),
            }
            effects.push("omp and other harnesses are not changed.".into());
            effects.push(format!("A copy of {id} at another scope is not changed."));
            let mut warnings = Vec::new();
            if matches!(kind, ActionKind::Install | ActionKind::Update) {
                warnings.push(TRUSTED.into());
                if scope == "project" {
                    warnings.push("Project scope controls where the plugin loads, not what it can do.".into());
                }
            }
            let mut args: Vec<String> = vec!["plugin".into(), claude_verb(kind).into(), id, "-s".into(), scope];
            if kind == ActionKind::Remove {
                args.push("-y".into());
            }
            args.push("--json".into());
            Ok(Preview {
                action,
                program: omgui_util::exec::resolve(program),
                args,
                cwd: cwd.to_owned(),
                effects,
                warnings,
                reload: Some(RELOAD_CLAUDE.into()),
                expected: None,
                #[cfg(feature = "opencode")]
                opencode_edit: None,
            })
        }
        ("codex", kind @ (ActionKind::Install | ActionKind::Remove)) => {
            let id = plugin_id(&action.target)?;
            if action.scope.as_deref() != Some("user") {
                return Err(CODEX_SCOPE.into());
            }
            let (verb, effects, warnings) = match kind {
                ActionKind::Install => (
                    "add",
                    vec![
                        format!("Installs {id} for Codex for your user (every project)."),
                        format!("Adds `[plugins.\"{id}\"] enabled = true` to Codex's config.toml through the Codex CLI."),
                        "omp, Claude Code and other harnesses are not changed.".into(),
                    ],
                    // The row's authPolicy is not part of an Action, so the sign-in hint stays a possibility.
                    vec![TRUSTED.into(), CODEX_SIGN_IN.into()],
                ),
                _ => ("remove", vec![format!("Uninstalls {id} from Codex and removes its local cache.")], Vec::new()),
            };
            Ok(Preview {
                action,
                program: omgui_util::exec::resolve(program),
                args: vec!["plugin".into(), verb.into(), id, "--json".into()],
                cwd: cwd.to_owned(),
                effects,
                warnings,
                reload: Some(RELOAD_CODEX.into()),
                expected: None,
                #[cfg(feature = "opencode")]
                opencode_edit: None,
            })
        }
        _ => Err(format!(
            "{} is not available natively for {harness} in OMGUI. Run the {harness} command in a terminal instead.",
            kind.label()
        )),
    }
}

/// Name-based native commands must still refer to the installation shown at preview.
pub fn preview_with_row(action: Action, program: &Path, cwd: &Path, row: Option<Plugin>) -> Result<Preview, String> {
    #[cfg(feature = "opencode")]
    if action.harness == crate::opencode::HARNESS { return super::opencode::preview(action, program, cwd, row, TRUSTED) }
    let mut plan = preview(action, program, cwd)?;
    if plan.action.harness == "antigravity" && plan.action.kind != ActionKind::Install {
        let row = row.filter(|row| row.id == plan.action.target && row.local.is_some() && matches!(row.installed, Installed::Yes { .. }))
            .ok_or("Refresh the Antigravity inventory and select an installed plugin first.")?;
        if plan.action.kind == ActionKind::Enable && let Some(details) = &row.native_details {
            plan.warnings.extend(details.warnings.iter().cloned());
        }
        plan.expected = Some(Box::new(row));
    }
    Ok(plan)
}

fn profile() -> String {
    let profile = std::env::var("OMP_PROFILE").or_else(|_| std::env::var("PI_PROFILE")).unwrap_or_default();
    let profile = profile.trim();
    if profile.is_empty() || profile == "default" { "default".into() } else { profile.into() }
}

/// The one argv word omp receives: owner/repo, an https or git URL, or a relative directory.
fn marketplace_source(raw: &str, cwd: &Path) -> Result<String, String> {
    let source = raw.trim();
    if source.is_empty() {
        return Err("Enter a marketplace source: owner/repo, a https:// URL, a git address, or a local directory.".into());
    }
    if let Some(control) = source.chars().find(|character| character.is_control()) {
        return Err(format!("The marketplace source contains the control character {control:?}."));
    }
    if source.starts_with('-') {
        return Err("A marketplace source cannot start with `-`.".into());
    }
    // omp may be a `.cmd` shim, so the source passes through cmd.exe: refuse anything it would interpret.
    if let Some(bad) = source.chars().find(|character| matches!(character, '"' | '%' | '&' | '|' | '<' | '>' | '^' | '!')) {
        return Err(format!("The marketplace source contains `{bad}`, which a Windows command shell would interpret."));
    }
    if source.starts_with('~') {
        if let Some(rest) = source.strip_prefix("~/").or_else(|| source.strip_prefix("~\\")) {
            let home = omgui_util::fs::home().ok_or_else(|| "Cannot locate the home directory for `~`.".to_owned())?;
            return local_dir(&home.join(rest), source);
        }
        return Err(format!("`{source}` is not a marketplace source. Use ~/directory, not `~` or `~user`."));
    }
    let path = Path::new(source);
    let first = path.components().next();
    let relative = matches!(first, Some(Component::CurDir | Component::ParentDir | Component::RootDir | Component::Prefix(_)))
        || source.starts_with(".\\") || source.starts_with("..\\");
    if relative {
        let candidate = match first {
            Some(Component::CurDir | Component::ParentDir) => cwd.join(path),
            _ if source.starts_with(".\\") || source.starts_with("..\\") => cwd.join(path),
            _ => path.to_owned(),
        };
        return local_dir(&candidate, source);
    }
    if let Some((scheme, rest)) = source.split_once("://") {
        return match scheme.to_ascii_lowercase().as_str() {
            "https" if valid_url(rest) => Ok(source.to_owned()),
            "https" => Err(format!("`{source}` is not a valid https URL.")),
            "http" => Err("Only https:// URLs are accepted; http:// is not secure.".into()),
            other => Err(format!("{other}:// sources are not supported. Use https:// or a local directory.")),
        };
    }
    if source.starts_with("git@") {
        let valid = source.split_once(':').is_some_and(|(host, path)| valid_git_host(host.strip_prefix("git@").unwrap_or_default()) && valid_repo_path(path));
        return if valid { Ok(source.to_owned()) } else { Err(format!("`{source}` is not a valid git@host:owner/repo address.")) };
    }
    if repo_reference(source) {
        return Ok(source.to_owned());
    }
    Err(format!("`{source}` is not a marketplace source. Use owner/repo, a https:// URL, a git@host:owner/repo address, or a local directory."))
}

fn local_dir(path: &Path, shown: &str) -> Result<String, String> {
    super::proven_dir(path).map(|path| path.to_string_lossy().into_owned()).ok_or_else(|| format!("No directory at {shown}."))
}

/// `https://host[:port][/path]`: a plain hostname (letters, digits, dots, hyphens) and an optional real port.
fn valid_url(rest: &str) -> bool {
    if rest.chars().any(char::is_whitespace) {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host = match authority.rsplit_once(':') {
        Some((host, port)) => {
            let valid_port = !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit())
                && port.parse::<u32>().is_ok_and(|port| (1..=65535).contains(&port));
            if !valid_port {
                return false;
            }
            host
        }
        None => authority,
    };
    !host.is_empty() && host.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
}

fn valid_git_host(host: &str) -> bool {
    !host.is_empty() && host.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
}

fn valid_repo_path(path: &str) -> bool {
    let path = path.trim_end_matches(".git");
    let mut parts = path.split('/');
    let (Some(owner), Some(repo), None) = (parts.next(), parts.next(), parts.next()) else { return false };
    valid_repo_part(owner) && valid_repo_part(repo)
}

fn valid_repo_part(part: &str) -> bool {
    !part.is_empty() && part != "." && part != ".." && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn repo_reference(source: &str) -> bool {
    match source.split_once('/') {
        Some((owner, repo)) => valid_repo_part(owner) && valid_repo_part(repo),
        None => false,
    }
}

pub async fn run(preview: Preview) -> Outcome {
    #[cfg(feature = "opencode")]
    if preview.action().harness == crate::opencode::HARNESS { return super::opencode::run(preview).await }
    #[cfg(feature = "acp")]
    if preview.action().harness == agy::ID { return agy::run(preview).await }
    #[cfg(feature = "omp")]
    {
        if preview.action().harness == "omp" {
            return run_with(preview, None).await;
        }
    }
    #[cfg(feature = "codex")]
    {
        if preview.action().harness == "codex" {
            return run_codex(preview).await;
        }
    }
    #[cfg(feature = "claude")]
    {
        if preview.action().harness == "claude" {
            let config = omgui_util::fs::home().map(|home| crate::kit::native::tool_home("CLAUDE_CONFIG_DIR", &home, ".claude"));
            return run_claude(preview, config.as_deref()).await;
        }
    }
    let action = preview.action().clone();
    Outcome { action, ok: false, summary: "Native plugin actions are unavailable in this build.".into(), code: None, stdout: String::new(), stderr: String::new(), reload: None }
}

#[cfg(feature = "omp")]
async fn run_with(preview: Preview, paths: Option<super::omp::MarketplacePaths>) -> Outcome {
    let mut outcome = outcome_of(&preview);
    let result = match preview.action().kind {
        ActionKind::AddMarketplace => verify_marketplace(&preview, paths, &mut outcome).await,
        _ => verify_scoped(&preview, &mut outcome).await,
    };
    outcome.finish(result)
}

#[cfg(any(feature = "omp", feature = "claude", feature = "codex", feature = "acp"))]
fn outcome_of(preview: &Preview) -> Outcome {
    Outcome {
        action: preview.action().clone(),
        ok: false,
        summary: String::new(),
        code: None,
        stdout: String::new(),
        stderr: String::new(),
        reload: preview.reload_value().map(str::to_owned),
    }
}

#[cfg(any(feature = "omp", feature = "claude", feature = "codex"))]
impl Preview {
    fn manager(&self) -> &'static str {
        match self.action().harness.as_str() {
            "omp" => "omp",
            "codex" => "Codex",
            "claude" => "Claude Code",
            _ => unreachable!("only plugin list managers use this command"),
        }
    }

    /// Run `plugin list --json` with the action's program, cwd and environment.
    /// A partial list must never be interpreted as proof of absence.
    async fn list_output(&self) -> Result<String, String> {
        let args = ["plugin".to_owned(), "list".to_owned(), "--json".to_owned()];
        let executed = execute(self.program(), &args, self.cwd(), LIST_TIMEOUT).await;
        let harness = &self.action().harness;
        if let Some(error) = executed.error {
            return Err(format!("could not run {}: {error}", self.manager()));
        }
        if executed.timed_out {
            return Err(format!("`{harness} plugin list --json` did not finish within 30 s."));
        }
        if executed.stdout_truncated {
            return Err(format!("`{harness} plugin list --json` printed more than 1 MiB of output."));
        }
        if executed.code != Some(0) {
            let code = executed.code.map_or_else(|| "unknown".into(), |code| code.to_string());
            return Err(format!("`{harness} plugin list --json` exited {code}.{}", first_line(&executed.stderr)));
        }
        Ok(executed.stdout)
    }

    fn unverified(&self, message: String) -> String {
        format!("{} reported success but {message}", self.manager())
    }
}

#[cfg(any(feature = "omp", feature = "claude", feature = "codex"))]
fn not_run(message: String) -> String { format!("Not run: {message}") }

#[cfg(any(feature = "omp", feature = "claude", feature = "codex"))]
impl Outcome {
    fn finish(mut self, result: Result<String, String>) -> Self {
        self.ok = result.is_ok();
        self.summary = match result { Ok(summary) | Err(summary) => summary };
        self
    }

    /// Keep command evidence even on failure. A successful exit permits the
    /// post-action check; only that check can report a verified change.
    async fn execute_action(&mut self, preview: &Preview) -> Result<(String, Option<serde_json::Value>), String> {
        let executed = execute(preview.program(), preview.args(), preview.cwd(), TIMEOUT).await;
        let truncated = executed.truncated();
        self.code = executed.code;
        self.stdout = executed.stdout;
        self.stderr = executed.stderr;
        let name = preview.manager();
        if let Some(error) = executed.error {
            return Err(format!("Could not run {name}: {error}"));
        }
        if executed.timed_out {
            return Err(format!("{name} did not finish within 120 s; its process tree was stopped."));
        }
        // omp verifies against its registry or list, not the command's stdout.
        if executed.stdout_truncated && self.action.harness != "omp" {
            return Err(format!("{name}'s output exceeded 1 MiB and was truncated; its result cannot be trusted."));
        }
        let id = &self.action.target;
        let kind = self.action.kind;
        // Claude's structured refusal takes precedence over a nonzero exit.
        #[cfg(feature = "claude")]
        let result = if self.action.harness == "claude" {
            let result = last_result(&self.stdout)?;
            if let Some(row) = &result
                && row.get("outcome").and_then(serde_json::Value::as_str) != Some("ok")
            {
                let message = row.get("message").and_then(serde_json::Value::as_str).unwrap_or("no message");
                let code = row.get("failureCode").and_then(serde_json::Value::as_str).map_or_else(String::new, |code| format!(" ({code})"));
                return Err(format!("Claude Code could not {} {id}: {message}{code}", claude_verb(kind)));
            }
            result
        } else {
            None
        };
        #[cfg(not(feature = "claude"))]
        let result = None;
        if self.code != Some(0) {
            let code = self.code.map_or_else(|| "unknown".into(), |code| code.to_string());
            let operation = match kind {
                ActionKind::AddMarketplace => "add the marketplace".to_owned(),
                _ => format!("{} {id}", preview.args()[1]),
            };
            return Err(format!("{name} could not {operation} (exit {code}).{}", first_line(&self.stderr)));
        }
        let note = if truncated { format!(" {name}'s output exceeded 1 MiB and was truncated.") } else { String::new() };
        Ok((note, result))
    }
}

/// Scope and preconditions are manager-specific. Once checked, installation
/// identity and the evidence for a version change have the same meaning.
#[cfg(any(feature = "omp", feature = "claude", feature = "codex"))]
fn verified(
    kind: ActionKind, before: Option<&serde_json::Value>, after: Option<&serde_json::Value>,
    enabled: Option<bool>, up_to_date: bool,
) -> bool {
    match kind {
        ActionKind::Install => before.is_none() && after.is_some(),
        ActionKind::Remove => before.is_some() && after.is_none(),
        ActionKind::Enable | ActionKind::Disable => {
            before.is_some() && after.is_some() && enabled == Some(kind == ActionKind::Enable)
        }
        ActionKind::Update => before.zip(after).is_some_and(|(old, new)| {
            up_to_date || old.get("version") != new.get("version") || old.get("lastUpdated") != new.get("lastUpdated")
        }),
        ActionKind::AddMarketplace => false,
    }
}

/// Runs one Codex lifecycle command and accepts it only when `codex plugin list --json` shows the change.
#[cfg(feature = "codex")]
async fn run_codex(preview: Preview) -> Outcome {
    let mut outcome = outcome_of(&preview);
    let result = verify_codex(&preview, &mut outcome).await;
    outcome.finish(result)
}

#[cfg(feature = "codex")]
async fn verify_codex(preview: &Preview, outcome: &mut Outcome) -> Result<String, String> {
    let action = preview.action();
    if action.scope.as_deref() != Some("user") {
        return Err(CODEX_SCOPE.into());
    }
    let (id, kind) = (action.target.as_str(), action.kind);
    let before = codex_list(preview).await.map_err(not_run)?;
    let before_target = codex_row(&before, id).map_err(not_run)?;
    match kind {
        ActionKind::Install if before_target.is_some() => return Err(format!("{id} is already installed in Codex.")),
        ActionKind::Remove if before_target.is_none() => return Err(format!("{id} is not installed in Codex.")),
        _ => {}
    }
    let (note, _) = outcome.execute_action(preview).await?;
    let after = codex_list(preview).await.map_err(|e| preview.unverified(e))?;
    let target = codex_row(&after, id).map_err(|e| preview.unverified(e))?;
    if !verified(kind, before_target, target, None, false) {
        return Err(match kind {
            ActionKind::Remove => format!("Codex reported success but {id} was still installed.{note}"),
            _ => format!("Codex reported success but {id} was not installed.{note}"),
        });
    }
    Ok(match kind {
        ActionKind::Install => {
            let version = target.and_then(|row| row.get("version")).and_then(serde_json::Value::as_str);
            match version {
                Some(version) => format!("Installed {id} for Codex ({version}).{note}"),
                None => format!("Installed {id} for Codex.{note}"),
            }
        }
        ActionKind::Remove => format!("Removed {id} from Codex.{note}"),
        _ => unreachable!(),
    })
}

/// Codex's plugin list run with the action's program, cwd and environment.
#[cfg(feature = "codex")]
async fn codex_list(preview: &Preview) -> Result<serde_json::Value, String> {
    let stdout = preview.list_output().await?;
    match super::codex_json(stdout.as_bytes()) {
        Ok(list) => Ok(list),
        Err(err) if err == "no JSON document" => Err("`codex plugin list --json` printed no JSON.".into()),
        Err(err) => Err(format!("`codex plugin list --json` printed unreadable JSON: {err}")),
    }
}

/// The installed row for `id` in Codex's list; a row Codex reports as not installed is absent.
#[cfg(feature = "codex")]
fn codex_row<'a>(list: &'a serde_json::Value, id: &str) -> Result<Option<&'a serde_json::Value>, String> {
    let mut matches = super::codex_installed_rows(list)?.iter()
        .filter(|row| codex_row_installed(row) && row.get("pluginId").and_then(serde_json::Value::as_str) == Some(id));
    let Some(first) = matches.next() else { return Ok(None) };
    if matches.next().is_some() {
        return Err(format!("`codex plugin list --json` lists {id} more than once."));
    }
    Ok(Some(first))
}

/// Only a row Codex marks `installed: true` counts as installed.
#[cfg(feature = "codex")]
fn codex_row_installed(row: &serde_json::Value) -> bool {
    row.get("installed").and_then(serde_json::Value::as_bool) == Some(true)
}

#[cfg(feature = "omp")]
async fn verify_marketplace(
    preview: &Preview, paths: Option<super::omp::MarketplacePaths>, outcome: &mut Outcome,
) -> Result<String, String> {
    let paths = paths.or_else(|| omgui_util::fs::home().and_then(|home| super::omp::marketplace_paths(&home).ok()))
        .ok_or("Cannot locate omp's configuration directory.")?;
    let before = super::omp::marketplace_names(&paths).map_err(not_run)?;
    let (note, _) = outcome.execute_action(preview).await?;
    let after = super::omp::marketplace_names(&paths)
        .map_err(|message| format!("omp reported success but its marketplace registry could not be read: {message}"))?;
    match after.difference(&before).map(String::as_str).collect::<Vec<_>>().as_slice() {
        [name] => Ok(format!("Added marketplace {name}.{note}")),
        [] => Err("omp reported success but no new marketplace was registered.".into()),
        names => Err(format!("omp reported success but registered several marketplaces: {}.", names.join(", "))),
    }
}

/// Runs one lifecycle command and accepts it only when `omp plugin list --json` shows the change.
#[cfg(feature = "omp")]
async fn verify_scoped(preview: &Preview, outcome: &mut Outcome) -> Result<String, String> {
    let action = preview.action();
    let scope = action.scope.as_deref().filter(|scope| matches!(*scope, "user" | "project"))
        .ok_or("Choose user or project scope.")?;
    let (id, kind) = (action.target.as_str(), action.kind);
    let before = plugin_list(preview).await.map_err(not_run)?;
    let before_target = entry(&before, id, scope).map_err(not_run)?;
    let (note, _) = outcome.execute_action(preview).await?;
    let after = plugin_list(preview).await.map_err(|e| preview.unverified(e))?;
    let target = entry(&after, id, scope).map_err(|e| preview.unverified(e))?;
    if other_scopes(&before, id, scope) != other_scopes(&after, id, scope) {
        return Err(format!("omp reported success but {id} at the other scope changed unexpectedly."));
    }
    // A missing enabled flag means enabled in omp. An unchanged flag is
    // not evidence that a requested toggle took effect.
    let toggle = match kind {
        ActionKind::Enable | ActionKind::Disable => before_target.zip(target).and_then(|(old, new)| {
            let was = enabled(old) != Some(false);
            let now = enabled(new) != Some(false);
            (was != now).then_some(now)
        }),
        _ => None,
    };
    if !verified(kind, before_target, target, toggle, false) {
        let state = match kind {
            ActionKind::Remove => "installed",
            ActionKind::Update if before_target.is_none() => "not installed",
            ActionKind::Update => "unchanged",
            _ => observed(target),
        };
        return Err(format!(
            "omp reported success but {id} is still {state} at {scope} scope.{}{note}",
            first_output(&outcome.stdout, &outcome.stderr),
        ));
    }
    let version = target.and_then(|entry| entry.get("version")).and_then(serde_json::Value::as_str);
    Ok(match kind {
        ActionKind::Install | ActionKind::Update => {
            let done = if kind == ActionKind::Install { "Installed" } else { "Updated" };
            match version {
                Some(version) => format!("{done} {id} at {scope} scope ({version}).{note}"),
                None => format!("{done} {id} at {scope} scope.{note}"),
            }
        }
        ActionKind::Remove => format!("Removed {id} from omp at {scope} scope.{note}"),
        ActionKind::Enable => format!("Enabled {id} at {scope} scope.{note}"),
        ActionKind::Disable => format!("Disabled {id} at {scope} scope.{note}"),
        ActionKind::AddMarketplace => unreachable!(),
    })
}

/// omp's own view of its plugins, run with the action's program, cwd and environment.
#[cfg(feature = "omp")]
async fn plugin_list(preview: &Preview) -> Result<serde_json::Value, String> {
    let stdout = preview.list_output().await?;
    let list: serde_json::Value = serde_json::from_str(stdout.trim())
        .map_err(|err| format!("`omp plugin list --json` printed unreadable JSON: {err}"))?;
    if !recognized_list(&list) {
        return Err("Unrecognized omp plugin list output.".into());
    }
    Ok(list)
}

/// The shape omp prints: `{npm: [...], marketplace: [{id, scope, entries: [...]}]}`.
#[cfg(feature = "omp")]
fn recognized_list(list: &serde_json::Value) -> bool {
    list.get("marketplace").and_then(serde_json::Value::as_array).is_some_and(|items| {
        items.iter().all(|item| item.get("entries").and_then(serde_json::Value::as_array).is_some())
    })
}

#[cfg(feature = "omp")]
fn marketplace_items(list: &serde_json::Value) -> impl Iterator<Item = &serde_json::Value> {
    list.get("marketplace").and_then(serde_json::Value::as_array).into_iter().flatten()
}

#[cfg(feature = "omp")]
fn item_scope(item: &serde_json::Value) -> Option<&str> {
    item.get("scope").and_then(serde_json::Value::as_str)
}

#[cfg(feature = "omp")]
fn entries(item: &serde_json::Value) -> impl Iterator<Item = &serde_json::Value> {
    item.get("entries").and_then(serde_json::Value::as_array).into_iter().flatten()
}

#[cfg(feature = "omp")]
fn entry_scope<'a>(item: &'a serde_json::Value, entry: &'a serde_json::Value) -> Option<&'a str> {
    entry.get("scope").and_then(serde_json::Value::as_str).or_else(|| item_scope(item))
}

/// The installed entry for `id` at exactly `scope`; more than one is ambiguous, not a lookup.
#[cfg(feature = "omp")]
fn entry<'a>(list: &'a serde_json::Value, id: &str, scope: &str) -> Result<Option<&'a serde_json::Value>, String> {
    let mut matches = marketplace_items(list)
        .filter(|item| item.get("id").and_then(serde_json::Value::as_str) == Some(id))
        .flat_map(|item| entries(item).filter(|entry| entry_scope(item, entry) == Some(scope)));
    let Some(first) = matches.next() else { return Ok(None) };
    if matches.next().is_some() {
        return Err(format!("`omp plugin list --json` lists {id} more than once at {scope} scope."));
    }
    Ok(Some(first))
}

/// Every entry for `id` at any other scope, compared before and after the action.
#[cfg(feature = "omp")]
fn other_scopes<'a>(list: &'a serde_json::Value, id: &str, scope: &str) -> Vec<&'a serde_json::Value> {
    let mut result = Vec::new();
    for item in marketplace_items(list).filter(|item| item.get("id").and_then(serde_json::Value::as_str) == Some(id)) {
        result.extend(entries(item).filter(|entry| entry_scope(item, entry) != Some(scope)));
    }
    result
}

#[cfg(feature = "omp")]
fn enabled(entry: &serde_json::Value) -> Option<bool> {
    entry.get("enabled").and_then(serde_json::Value::as_bool)
}

/// Runs one Claude Code lifecycle command and accepts it only when the JSON result, settings and `claude plugin list --json` agree.
#[cfg(feature = "claude")]
async fn run_claude(preview: Preview, config: Option<&Path>) -> Outcome {
    let mut outcome = outcome_of(&preview);
    let result = verify_claude(&preview, config, &mut outcome).await;
    outcome.finish(result)
}

#[cfg(feature = "claude")]
async fn verify_claude(preview: &Preview, config: Option<&Path>, outcome: &mut Outcome) -> Result<String, String> {
    let action = preview.action();
    let scope = action.scope.as_deref().filter(|scope| matches!(*scope, "user" | "project" | "local"))
        .ok_or("Choose user, project or local scope.")?;
    let (id, kind) = (action.target.as_str(), action.kind);
    let before = claude_list(preview).await.map_err(not_run)?;
    let before_target = claude_entry(&before, id, scope, preview.cwd()).map_err(not_run)?;
    let before_enabled = super::claude::scope_enabled(scope, preview.cwd(), config, id);
    let precondition = match kind {
        ActionKind::Install if before_target.is_some() => Some(format!("{id} is already installed at {scope} scope.")),
        ActionKind::Update | ActionKind::Remove | ActionKind::Enable | ActionKind::Disable if before_target.is_none() => {
            Some(format!("{id} is not installed at {scope} scope."))
        }
        ActionKind::Enable => match before_enabled {
            Some(false) => None,
            Some(true) => Some(format!("{id} is already enabled at {scope} scope.")),
            None => Some(format!("Claude Code does not report whether {id} is enabled at {scope} scope.")),
        },
        ActionKind::Disable => match before_enabled {
            Some(false) => Some(format!("{id} is already disabled at {scope} scope.")),
            _ => None,
        },
        _ => None,
    };
    if let Some(message) = precondition {
        return Err(message);
    }
    let before_other_settings = claude_other_settings(scope, preview.cwd(), config, id);
    let (note, result) = outcome.execute_action(preview).await?;
    let result = result.ok_or("Claude Code reported no result.")?;
    let after = claude_list(preview).await.map_err(|e| preview.unverified(e))?;
    if claude_other_scopes(&before, id, scope, preview.cwd()) != claude_other_scopes(&after, id, scope, preview.cwd())
        || before_other_settings != claude_other_settings(scope, preview.cwd(), config, id)
    {
        return Err(format!("Claude Code reported success but {id} at another scope changed unexpectedly."));
    }
    let target = claude_entry(&after, id, scope, preview.cwd()).map_err(|e| preview.unverified(e))?;
    let after_enabled = super::claude::scope_enabled(scope, preview.cwd(), config, id);
    let up_to_date = kind == ActionKind::Update
        && before_target.is_some()
        && target.is_some()
        && result.get("updateOutcome").and_then(serde_json::Value::as_str) == Some("up_to_date");
    if !verified(kind, before_target, target, after_enabled, up_to_date) {
        let state = match kind {
            ActionKind::Remove => "installed",
            ActionKind::Enable => "disabled",
            ActionKind::Disable => "enabled",
            ActionKind::Update if target.is_some() => "unchanged",
            ActionKind::Update => "not installed",
            _ => "not installed",
        };
        return Err(format!("Claude Code reported success but {id} is still {state} at {scope} scope.{note}"));
    }
    let version = target.and_then(|entry| entry.get("version")).and_then(serde_json::Value::as_str);
    if up_to_date {
        let version = version.or_else(|| result.get("newVersion").and_then(serde_json::Value::as_str));
        return Ok(match version {
            Some(version) => format!("Already at the latest version ({version}).{note}"),
            None => format!("Already at the latest version.{note}"),
        });
    }
    Ok(match kind {
        ActionKind::Install | ActionKind::Update => {
            let done = if kind == ActionKind::Install { "Installed" } else { "Updated" };
            match version {
                Some(version) => format!("{done} {id} for Claude Code at {scope} scope ({version}).{note}"),
                None => format!("{done} {id} for Claude Code at {scope} scope.{note}"),
            }
        }
        ActionKind::Remove => format!("Removed {id} from Claude Code at {scope} scope.{note}"),
        ActionKind::Enable => format!("Enabled {id} at {scope} scope.{note}"),
        ActionKind::Disable => format!("Disabled {id} at {scope} scope.{note}"),
        ActionKind::AddMarketplace => unreachable!(),
    })
}

/// Claude Code's plugin list run with the action's program, cwd and environment.
#[cfg(feature = "claude")]
async fn claude_list(preview: &Preview) -> Result<serde_json::Value, String> {
    let stdout = preview.list_output().await?;
    let list: serde_json::Value = serde_json::from_str(stdout.trim())
        .map_err(|err| format!("`claude plugin list --json` printed unreadable JSON: {err}"))?;
    let Some(rows) = list.as_array() else {
        return Err("Unrecognized Claude Code plugin list output.".into());
    };
    if !rows.iter().all(claude_list_row) {
        return Err("Unrecognized Claude Code plugin list output.".into());
    }
    Ok(list)
}

/// A list row OMGUI can trust: builtins aside, a known scope, a boolean enabled flag and a project path where required.
#[cfg(feature = "claude")]
fn claude_list_row(entry: &serde_json::Value) -> bool {
    let Some(id) = entry.get("id").and_then(serde_json::Value::as_str) else { return false };
    if id.ends_with("@builtin") {
        return true;
    }
    let scope = entry.get("scope").and_then(serde_json::Value::as_str);
    if !matches!(scope, Some("user" | "project" | "local" | "managed")) {
        return false;
    }
    if !entry.get("enabled").is_some_and(serde_json::Value::is_boolean) {
        return false;
    }
    if matches!(scope, Some("project" | "local")) && entry.get("projectPath").and_then(serde_json::Value::as_str).is_none() {
        return false;
    }
    true
}

/// The last line Claude Code printed that starts a JSON result; a malformed one is a failure, not an absence.
#[cfg(feature = "claude")]
fn last_result(stdout: &str) -> Result<Option<serde_json::Value>, String> {
    let Some(line) = stdout.lines().rev().map(str::trim).find(|line| line.starts_with('{')) else {
        return Ok(None);
    };
    serde_json::from_str(line).map(Some).map_err(|err| format!("Claude Code's result line is unreadable JSON: {err}"))
}

/// Whether an entry is the `id` at `scope` for the (already canonical) workspace.
#[cfg(feature = "claude")]
fn claude_is_match(entry: &serde_json::Value, id: &str, scope: &str, cwd: &Path) -> bool {
    entry.get("id").and_then(serde_json::Value::as_str) == Some(id)
        && entry.get("scope").and_then(serde_json::Value::as_str) == Some(scope)
        && (!matches!(scope, "project" | "local") || claude_project(entry, cwd))
}

#[cfg(feature = "claude")]
fn claude_project(entry: &serde_json::Value, cwd: &Path) -> bool {
    let Some(project) = entry.get("projectPath").and_then(serde_json::Value::as_str) else { return false };
    let project = Path::new(project);
    omgui_util::fs::canonicalize(project).unwrap_or_else(|_| project.to_owned()) == cwd
}

/// The installed entry for `id` at exactly `scope`; more than one is ambiguous, not a lookup.
#[cfg(feature = "claude")]
fn claude_entry<'a>(list: &'a serde_json::Value, id: &str, scope: &str, cwd: &Path) -> Result<Option<&'a serde_json::Value>, String> {
    let cwd = omgui_util::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned());
    let mut matches = list.as_array().into_iter().flatten().filter(|entry| claude_is_match(entry, id, scope, &cwd));
    let Some(first) = matches.next() else { return Ok(None) };
    if matches.next().is_some() {
        return Err(format!("`claude plugin list --json` lists {id} more than once at {scope} scope."));
    }
    Ok(Some(first))
}

/// The install-owned fields of a list row; `enabled`/`projectEnabled` merge scopes and are not per-copy state.
#[cfg(feature = "claude")]
fn install_owned(entry: &serde_json::Value) -> String {
    const FIELDS: [&str; 7] = ["id", "scope", "version", "installPath", "installedAt", "lastUpdated", "projectPath"];
    let mut fields: Vec<String> = FIELDS
        .iter()
        .map(|key| format!("{key}={}", entry.get(*key).map_or_else(|| "null".into(), |value| value.to_string())))
        .collect();
    fields.sort();
    fields.join("\u{1f}")
}

/// Every entry for `id` outside the verified scope, compared before and after as an order-independent multiset.
#[cfg(feature = "claude")]
fn claude_other_scopes(list: &serde_json::Value, id: &str, scope: &str, cwd: &Path) -> Vec<String> {
    let cwd = omgui_util::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned());
    let mut rows: Vec<String> = list.as_array().into_iter().flatten().filter(|entry| {
        entry.get("id").and_then(serde_json::Value::as_str) == Some(id) && !claude_is_match(entry, id, scope, &cwd)
    }).map(install_owned).collect();
    rows.sort();
    rows
}

/// The other scopes' `enabledPlugins[id]` values, compared before and after the action.
#[cfg(feature = "claude")]
fn claude_other_settings(scope: &str, cwd: &Path, config: Option<&Path>, id: &str) -> Vec<(&'static str, Option<bool>)> {
    ["user", "project", "local"]
        .into_iter()
        .filter(|other| *other != scope)
        .map(|other| (other, super::claude::scope_enabled(other, cwd, config, id)))
        .collect()
}

fn first_line(stderr: &str) -> String {
    stderr.lines().map(str::trim).find(|line| !line.is_empty()).map_or_else(String::new, |line| format!(" {line}"))
}

/// omp prints its refusals on stdout, so a failed verification quotes whichever stream spoke.
#[cfg(feature = "omp")]
fn first_output(stdout: &str, stderr: &str) -> String {
    let line = first_line(stdout);
    if line.is_empty() { first_line(stderr) } else { line }
}

struct Executed {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    stdout_truncated: bool,
    stderr_truncated: bool,
    timed_out: bool,
    error: Option<String>,
}

impl Executed {
    fn truncated(&self) -> bool {
        self.stdout_truncated || self.stderr_truncated
    }
}

#[cfg(windows)]
type Child = Box<dyn process_wrap::tokio::ChildWrapper>;
#[cfg(not(windows))]
type Child = tokio::process::Child;

fn spawn_child(program: &Path, args: &[String], cwd: &Path, agy: bool) -> std::io::Result<Child> {
    use std::process::Stdio;
    let mut command = tokio::process::Command::new(program);
    command.args(args).current_dir(cwd).stdin(Stdio::null())
        .stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    if agy { command.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true"); }
    let mut command = omgui_util::workload::track_tokio(command, omgui_util::workload::Owner::Job("Plugin action".into()))?;
    #[cfg(unix)]
    command.command_mut().process_group(0);
    #[cfg(windows)]
    {
        use omgui_util::exec::NoWindow as _;
        command.command_mut().no_window();
        let mut command = command.wrapped();
        omgui_util::exec::job_tree(&mut command);
        command.spawn()
    }
    #[cfg(not(windows))]
    command.spawn()
}

fn take_stdout(child: &mut Child) -> Option<tokio::process::ChildStdout> {
    #[cfg(windows)]
    {
        child.stdout().take()
    }
    #[cfg(not(windows))]
    {
        child.stdout.take()
    }
}

fn take_stderr(child: &mut Child) -> Option<tokio::process::ChildStderr> {
    #[cfg(windows)]
    {
        child.stderr().take()
    }
    #[cfg(not(windows))]
    {
        child.stderr.take()
    }
}

async fn wait_child(child: &mut Child) -> std::io::Result<std::process::ExitStatus> {
    child.wait().await
}

async fn kill_tree(child: &mut Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // SAFETY: `spawn_child` made the child the leader of its own process group, so the group is ours to kill.
        unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGKILL); }
    }
    let _ = child.start_kill();
    let _ = wait_child(child).await;
}

async fn execute(program: &Path, args: &[String], cwd: &Path, timeout: Duration) -> Executed {
    execute_native(program, args, cwd, timeout, false).await
}

async fn execute_native(program: &Path, args: &[String], cwd: &Path, timeout: Duration, agy: bool) -> Executed {
    let mut child = match spawn_child(program, args, cwd, agy) {
        Ok(child) => child,
        Err(err) => return Executed {
            code: None,
            stdout: String::new(),
            stderr: String::new(),
            stdout_truncated: false,
            stderr_truncated: false,
            timed_out: false,
            error: Some(err.to_string()),
        },
    };
    let mut stdout = take_stdout(&mut child);
    let mut stderr = take_stderr(&mut child);
    let collected = tokio::time::timeout(timeout, async {
        let (stdout, stderr) = tokio::join!(drain(stdout.take()), drain(stderr.take()));
        (stdout, stderr, wait_child(&mut child).await)
    })
    .await;
    match collected {
        Ok((stdout, stderr, status)) => {
            let error = stdout.error.or(stderr.error).map(|error| format!("reading the native command's output failed: {error}"));
            Executed {
                code: status.ok().and_then(|status| status.code()),
                stdout: stdout.text,
                stderr: stderr.text,
                stdout_truncated: stdout.truncated,
                stderr_truncated: stderr.truncated,
                timed_out: false,
                error,
            }
        }
        Err(_) => {
            kill_tree(&mut child).await;
            Executed {
                code: None,
                stdout: String::new(),
                stderr: String::new(),
                stdout_truncated: false,
                stderr_truncated: false,
                timed_out: true,
                error: None,
            }
        }
    }
}

/// The bytes one pipe produced, whether more followed, and any read failure.
struct Captured {
    text: String,
    truncated: bool,
    error: Option<String>,
}

/// Keeps the first [`OUTPUT_LIMIT`] bytes but keeps reading, so the child never blocks on a full pipe.
async fn drain(pipe: Option<impl tokio::io::AsyncRead + Unpin>) -> Captured {
    use tokio::io::AsyncReadExt;
    let Some(mut pipe) = pipe else { return Captured { text: String::new(), truncated: false, error: None } };
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut truncated = false;
    let mut error = None;
    loop {
        match pipe.read(&mut chunk).await {
            Ok(0) => break,
            Ok(read) => {
                let room = OUTPUT_LIMIT as usize - bytes.len();
                if room > 0 {
                    bytes.extend_from_slice(&chunk[..read.min(room)]);
                }
                truncated |= read > room;
            }
            Err(err) => {
                error = Some(err.to_string());
                break;
            }
        }
    }
    Captured { text: String::from_utf8_lossy(&bytes).into_owned(), truncated, error }
}

#[cfg(test)]
#[path = "actions_tests.rs"]
mod tests;
