use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{LaunchReviewFile, SessionConfig};
use omgui_core::{Dom, attr};
use omgui_util::error::{Errc, Result, fail};
use serde_json::{Value, json};
use std::{fs, io, path::Path};

// Qualified against Claude Code 2.1.346 in a loopback-only Linux namespace.
#[cfg(target_os = "linux")]
pub(super) const LEVELS: &[AccessLevel] = &AccessLevel::ALL;
#[cfg(not(target_os = "linux"))]
pub(super) const LEVELS: &[AccessLevel] = &[];

pub(super) fn review(cwd: &Path) -> Result<Vec<LaunchReviewFile>> {
    crate::launch_review::review(cwd, &[".claude/settings.json", ".claude/settings.local.json", ".mcp.json"])
}

pub(super) fn inherit(config: &mut SessionConfig, dom: &Dom) -> Result<()> {
    if let Some(saved) = dom.root().and_then(|root| root.attr(attr::DELEGATED_ACCESS)) {
        let ceiling = AccessLevel::parse(saved.as_str().unwrap_or_default())?;
        config.delegated_access = Some(ceiling.for_child(config.delegated_access, LEVELS)?);
    }
    Ok(())
}

pub(super) fn prepare(config: &mut SessionConfig, grant: AccessLevel) -> Result<()> {
    // Managed hooks are the exception to Claude's safe-mode and disableAllHooks
    // flags. Don't start the CLI with an unqualified local managed configuration.
    for entry in ["managed-settings.json", "managed-settings.d", "managed-mcp.json"] {
        match fs::symlink_metadata(Path::new("/etc/claude-code").join(entry)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
            Ok(_) => return fail(Errc::Unsupported, "Claude Code delegated launches do not support local managed settings"),
        }
    }
    // Validate on reopen as well. Safe mode prevents even approved repository
    // configuration from becoming a permission or startup execution source.
    review(&config.cwd)?;
    config.approval_mode = Some(mode(grant).into());
    Ok(())
}

pub(super) fn mode(grant: AccessLevel) -> &'static str {
    match grant {
        AccessLevel::ReadOnly => "plan",
        AccessLevel::Ask => "default",
        AccessLevel::Edits => "acceptEdits",
        AccessLevel::Full => "bypassPermissions",
    }
}

const READ_TOOLS: &str = "Read,Glob,Grep,AskUserQuestion";
const EDIT_TOOLS: &str = "Read,Glob,Grep,AskUserQuestion,Write,Edit,NotebookEdit,Bash";

pub(super) fn settings(grant: AccessLevel) -> Value {
    let mut settings = json!({"disableAllHooks": true, "autoMemoryEnabled": false});
    if grant != AccessLevel::Full {
        let ask: &[&str] = if grant == AccessLevel::Ask {
            &["Bash", "PowerShell", "Write", "Edit", "MultiEdit", "NotebookEdit"]
        } else {
            &["Bash", "PowerShell"]
        };
        settings["permissions"] = json!({
            "ask": ask,
            "disableBypassPermissionsMode": "disable",
            "disableAutoMode": "disable",
        });
    }
    settings
}

pub(super) fn add_args(args: &mut Vec<String>, grant: AccessLevel, disabled: &[String]) {
    args.extend(["--safe-mode", "--setting-sources", "", "--strict-mcp-config", "--no-chrome", "--disable-slash-commands", "--settings"].map(str::to_owned));
    args.push(settings(grant).to_string());
    if grant != AccessLevel::Full {
        let tools = if grant == AccessLevel::ReadOnly { READ_TOOLS } else { EDIT_TOOLS };
        args.extend(["--restricted", "--tools", tools].map(str::to_owned));
    }
    let denied = if disabled.is_empty() { "EnterPlanMode,ExitPlanMode".into() }
        else { format!("EnterPlanMode,ExitPlanMode,{}", disabled.join(",")) };
    args.extend(["--disallowedTools".into(), denied]);
}

pub(super) fn permits_request(grant: AccessLevel, name: &str) -> bool {
    match grant {
        AccessLevel::ReadOnly => READ_TOOLS.split(',').any(|tool| tool == name),
        AccessLevel::Ask | AccessLevel::Edits => EDIT_TOOLS.split(',').any(|tool| tool == name),
        AccessLevel::Full => !matches!(name, "EnterPlanMode" | "ExitPlanMode"),
    }
}
