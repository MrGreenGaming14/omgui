//! Steps grammar parsing and script-file path constraints (#488).

use std::path::{Component, Path, PathBuf};

use crate::script::api::{Action, UNARY_ACTIONS};

/// Parses one step string into an action.
///
/// `prefix: rest` with `prefix` in `UNARY_ACTIONS` maps to that action;
/// `set: key=value` splits on the first `=`. Anything else is a palette command
/// id (`Command`); nested `button.<id>` references are rejected.
pub(crate) fn parse_step(step: &str) -> Result<Action, String> {
    let step = step.trim();
    if step.is_empty() {
        return Err("empty step".into());
    }

    if let Some((prefix, rest)) = step.split_once(':') {
        let prefix = prefix.trim();
        if let Some((_, make)) = UNARY_ACTIONS.iter().find(|(name, _)| *name == prefix) {
            return Ok(make(rest.trim().to_string()));
        }
        if prefix == "set" {
            return match rest.trim().split_once('=') {
                Some((key, value)) if !key.trim().is_empty() => {
                    Ok(Action::Set(key.trim().to_string(), value.trim().to_string()))
                }
                _ => Err(format!("malformed set step: {step:?} (expected `set: key=value`)")),
            };
        }
    }

    if is_nested_button(step) {
        return Err(format!("nested button reference is not allowed: {step:?}"));
    }
    Ok(Action::Command(step.to_string()))
}

/// Reject the entire dispatcher prefix, regardless of how `id` was formed.
pub(crate) fn is_nested_button(id: &str) -> bool {
    id.trim().starts_with("button.")
}

/// Resolves a `file` value relative to `profile_dir/scripts/`.
///
/// Neither `scripts/` nor any descendant on the path may be a symlink.
/// Only regular files inside the canonical `scripts/` directory are accepted.
pub(crate) fn resolve_script_file(file: &Path, profile_dir: &Path) -> Result<PathBuf, String> {
    if file.as_os_str().is_empty() {
        return Err("script file must be relative to scripts/".into());
    }
    let profile = profile_dir
        .canonicalize()
        .map_err(|e| format!("cannot resolve profile dir {}: {e}", profile_dir.display()))?;
    let scripts = profile.join("scripts");
    let mut resolved = scripts.clone();
    require_script_entry(&resolved, true)?;

    let mut components = file.components().peekable();
    while let Some(component) = components.next() {
        let Component::Normal(name) = component else {
            return Err(format!("script file path must not contain {component:?}"));
        };
        resolved.push(name);
        require_script_entry(&resolved, components.peek().is_some())?;
    }
    let canonical = resolved
        .canonicalize()
        .map_err(|e| format!("cannot resolve script file {}: {e}", resolved.display()))?;
    if !canonical.starts_with(&scripts) {
        return Err(format!("script file escapes the scripts directory: {}", file.display()));
    }
    Ok(canonical)
}

fn require_script_entry(path: &Path, directory: bool) -> Result<(), String> {
    let meta = path
        .symlink_metadata()
        .map_err(|e| format!("cannot check script path {}: {e}", path.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("symlinks are not allowed in script paths: {}", path.display()));
    }
    if !(if directory { meta.is_dir() } else { meta.is_file() }) {
        let kind = if directory { "directory" } else { "regular file" };
        return Err(format!("script path is not a {kind}: {}", path.display()));
    }
    Ok(())
}
