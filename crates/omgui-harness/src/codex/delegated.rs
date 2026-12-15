//! Delegation policy for the qualified Codex app-server version, not ordinary sessions.
use super::{permission::{self, Preset}, str_at};
use omgui_contracts_base::delegation::{AccessLevel, mode_access};
use omgui_contracts_harness::{LaunchReviewFile, SessionConfig};
use omgui_util::error::{Errc, Result, fail};
use serde_json::{Value as Json, json};
use std::{fs, io::{ErrorKind, Read}, path::{Path, PathBuf}};
use tokio::process::Command;

// on-request + workspace-write lets model-generated shell commands run without
// asking; it therefore does not implement Edits. Windows has not been probed.
#[cfg(target_os = "linux")]
pub(super) const LEVELS: &[AccessLevel] = &[AccessLevel::ReadOnly, AccessLevel::Ask, AccessLevel::Full];
#[cfg(not(target_os = "linux"))]
pub(super) const LEVELS: &[AccessLevel] = &[];

pub(super) fn launch_review(cwd: &Path) -> Result<Vec<LaunchReviewFile>> {
    crate::launch_review::review(cwd, &[".codex/config.toml", ".codex/hooks.json"])
}

pub(super) struct Policy {
    pub preset: &'static Preset,
    access: AccessLevel,
    cwd: PathBuf,
    codex_home: Option<PathBuf>,
}

impl Policy {
    pub fn prepare(config: &mut SessionConfig) -> Result<Option<Self>> {
        let Some(grant) = config.delegated_access else { return Ok(None) };
        // A stale preference above the grant (or a non-qualified preset) never
        // becomes native policy. An explicit qualified lower preset is safe.
        let access = config.approval_mode.as_deref().filter(|name| permission::requested(Some(name)).is_some())
            .map(|name| mode_access(super::HARNESS, Some(name)))
            .filter(|level| *level < grant && LEVELS.contains(level)).unwrap_or(grant);
        let preset = match access {
            AccessLevel::ReadOnly => &permission::READ_ONLY,
            AccessLevel::Ask => &permission::ASK,
            AccessLevel::Full => &permission::FULL,
            AccessLevel::Edits => return fail(Errc::Unsupported, "target_access_unsupported"),
        };
        config.cwd = omgui_util::fs::canonicalize(&config.cwd)?;
        if config.cwd.to_str().is_none() {
            return fail(Errc::InvalidArgument, "Delegated Codex requires a UTF-8 workspace path");
        }
        // The app owns review/consent. Repeat the structural checks here so a
        // replacement with a linked, special or oversized file fails closed.
        launch_review(&config.cwd)?;
        let codex_home = std::env::var_os("CODEX_HOME").filter(|value| !value.is_empty()).map(PathBuf::from);
        if codex_home.as_ref().is_some_and(|dir| !dir.is_absolute() || dir.to_str().is_none()) {
            return fail(Errc::InvalidArgument, "Delegated Codex requires an absolute UTF-8 CODEX_HOME");
        }
        if access != AccessLevel::Full {
            let native_home = if let Some(dir) = &codex_home {
                omgui_util::fs::canonicalize(dir)?
            } else {
                let Some(home) = std::env::home_dir() else { return fail(Errc::InvalidArgument, "Cannot locate Codex sign-in directory") };
                home.join(".codex")
            };
            match fs::symlink_metadata(native_home.join("environments.toml")) {
                Ok(_) => return fail(Errc::Rejected, "Restricted Codex delegation cannot use configured external environments"),
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            check_native_settings(&native_home)?;
            config.host_tools.clear();
            config.mcp_servers.clear();
        }
        Ok(Some(Self { preset, access, cwd: config.cwd.clone(), codex_home }))
    }

    pub fn restricted(&self) -> bool {
        self.access != AccessLevel::Full
    }

    pub fn configure(&self, cmd: &mut Command) {
        // The native CLI owns its login. Keep its normal home (and hence
        // native auth store), not caller-supplied CODEX_HOME or API keys.
        if let Some(home) = &self.codex_home { cmd.env("CODEX_HOME", home); }
        // 0.177.3 accepts "untrusted" on thread opens but rejects it as a CLI
        // config value. Boot restricted sessions read-only until open confirms the grant.
        let boot = if self.restricted() { &permission::READ_ONLY } else { self.preset };
        for (key, value) in [("approval_policy", boot.policy), ("sandbox_mode", boot.sandbox), ("approvals_reviewer", "user")] {
            cmd.args(["-c", &format!("{key}={value:?}")]);
        }
        // Linked Git worktrees may source hooks from the original checkout,
        // which is not among the reviewed ancestors of the child workspace.
        cmd.args(["-c", "features.hooks=false"]);
        if !self.restricted() { return; }
        for setting in [
            "sandbox_workspace_write={writable_roots=[],network_access=false,exclude_tmpdir_env_var=true,exclude_slash_tmp=true}",
            "allow_login_shell=false",
            "shell_environment_policy={inherit=\"core\"}",
            "web_search=\"disabled\"",
            "features.apps=false",
            "features.plugins=false",
            "features.browser_use=false",
            "features.computer_use=false",
            "features.image_generation=false",
            "features.multi_agent=false",
            "features.multi_agent_v2=false",
            "features.skill_mcp_dependency_install=false",
            "features.skip_host_skill_discovery=true",
            "features.shell_snapshot=false",
            "features.exec_permission_approvals=false",
            "features.request_permissions_tool=false",
        ] {
            cmd.args(["-c", setting]);
        }
    }

    fn confirmed(&self, settings: &Json, sandbox: &Json) -> bool {
        str_at(settings, "approvalPolicy") == Some(self.preset.policy)
            && str_at(settings, "approvalsReviewer") == Some("user")
            && str_at(settings, "cwd").map(Path::new) == Some(self.cwd.as_path())
            && settings.get("activePermissionProfile").is_none_or(Json::is_null)
            && *sandbox == match self.access {
                AccessLevel::ReadOnly => json!({"type": "readOnly", "networkAccess": false}),
                AccessLevel::Ask => json!({"type": "workspaceWrite", "writableRoots": [], "networkAccess": false, "excludeTmpdirEnvVar": true, "excludeSlashTmp": true}),
                _ => json!({"type": "dangerFullAccess"}),
            }
    }

    fn single_workspace(&self, value: &Json) -> bool {
        value.as_array().is_some_and(|roots| matches!(roots.as_slice(), [root] if root.as_str().map(Path::new) == Some(self.cwd.as_path())))
    }

    fn local_environment(&self, value: &Json) -> bool {
        value.as_array().is_some_and(|envs| matches!(envs.as_slice(), [env]
            if str_at(env, "environmentId") == Some("local")
            && str_at(env, "cwd").map(Path::new) == Some(self.cwd.as_path())
            && self.single_workspace(&env["runtimeWorkspaceRoots"])))
    }

    pub fn confirmed_open(&self, result: &Json) -> bool {
        self.confirmed(result, &result["sandbox"])
            && self.single_workspace(&result["runtimeWorkspaceRoots"])
            && self.local_environment(&result["thread"]["environments"])
    }

    pub fn confirmed_update(&self, params: &Json) -> bool {
        let settings = &params["threadSettings"];
        str_at(params, "threadId").is_some()
            && self.confirmed(settings, &settings["sandboxPolicy"])
            && self.local_environment(&settings["environments"])
    }

    pub fn refused_request(&self, method: &str, params: &Json, thread: Option<&str>) -> Option<Json> {
        let wrong_thread = thread.is_none() || thread != str_at(params, "threadId");
        match method {
            // These may grant new permissions for an entire turn; a delegated
            // approval may allow one concrete action, not a new policy.
            "item/permissions/requestApproval" => Some(json!({"permissions": {}, "scope": "turn"})),
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval"
                if wrong_thread || self.access == AccessLevel::ReadOnly => Some(json!({"decision": "decline"})),
            "item/tool/call" if wrong_thread || self.restricted() => Some(json!({"contentItems": [], "success": false})),
            "mcpServer/elicitation/request" if wrong_thread || self.restricted() => Some(json!({"action": "decline", "content": null})),
            _ => None,
        }
    }
}

fn check_native_settings(home: &Path) -> Result<()> {
    // Native user rules can skip supervision and the sandbox altogether. A
    // merged `-c` override cannot clear these directories or unknown tables
    // such as MCP servers. Reject unsafe native settings, leaving them intact.
    let config = home.join("config.toml");
    let unsafe_config = || fail(Errc::Rejected, "Restricted Codex delegation cannot run with this native config.toml; use a Codex home configured only for native sign-in and preferences");
    match fs::symlink_metadata(&config) {
        Ok(meta) => {
            const LIMIT: u64 = 64 * 1024;
            if !meta.is_file() || meta.len() > LIMIT { return unsafe_config(); }
            let mut contents = String::new();
            fs::File::open(&config)?.take(LIMIT + 1).read_to_string(&mut contents)?;
            if contents.len() as u64 > LIMIT { return unsafe_config(); }
            let Ok(document) = contents.parse::<toml_edit::DocumentMut>() else { return unsafe_config() };
            if !document.iter().all(|(key, _)| matches!(key,
                "model" | "model_reasoning_effort" | "model_reasoning_summary" | "model_verbosity" |
                "cli_auth_credentials_store" | "forced_chatgpt_workspace_id" | "forced_login_method" |
                "approval_policy" | "approvals_reviewer" | "sandbox_mode" | "sandbox_workspace_write" |
                "personality" | "service_tier" | "tui" | "notice" | "history" |
                "suppress_unstable_features_warning" | "check_for_update_on_startup"
            )) { return unsafe_config(); }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let rules = home.join("rules");
    match fs::symlink_metadata(&rules) {
        Ok(meta) if meta.is_dir() => {
            for entry in fs::read_dir(rules)? {
                if entry?.path().extension().is_some_and(|ext| ext == "rules") {
                    return fail(Errc::Rejected, "Restricted Codex delegation cannot load native exec-policy rules");
                }
            }
        }
        Ok(_) => return fail(Errc::Rejected, "Restricted Codex delegation cannot use an unsafe native rules directory"),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    // System configuration takes part in Codex's project trust decision and
    // can apply policy rules outside the project review or user settings.
    match fs::symlink_metadata("/etc/codex") {
        Ok(_) => fail(Errc::Rejected, "Restricted Codex delegation does not support system Codex configuration"),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}
