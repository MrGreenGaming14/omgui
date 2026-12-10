//! Validates profile controls without compiling their scripts.

use std::path::{Component, Path};

use super::{Button, ParamType, Profile, TileDef};

/// Whether `id` is a valid control id: nonempty lowercase `[a-z0-9-]+`.
pub fn valid_control_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Whether `file` is a portable relative script path: nonempty, no absolute/traversal/
/// drive/UNC components (mirrors the compiler's `resolve_script_file` constraints).
fn portable_script_path(file: &Path) -> bool {
    if file.as_os_str().is_empty() {
        return false;
    }
    file.components().all(|component| match component {
        Component::Normal(name) => {
            let name = name.to_string_lossy();
            // `Path::components` only splits on host-native separators, so a
            // Windows drive/UNC string is a single `Normal` component on Unix;
            // reject it lexically to keep paths portable on both OSes.
            !name.contains('\\')
                && !(name.len() >= 2 && name.as_bytes()[0].is_ascii_alphabetic() && name.as_bytes()[1] == b':')
        }
        _ => false,
    })
}

impl Button {
    /// Checks the id, action shape and script path without compiling the script.
    pub fn validate(&self) -> std::result::Result<(), String> {
        if !valid_control_id(&self.id) {
            return Err(format!("invalid id `{}`: must match [a-z0-9-]+", self.id));
        }
        let actions = usize::from(!self.steps.is_empty())
            + usize::from(self.script.as_deref().is_some_and(|s| !s.trim().is_empty()))
            + usize::from(self.file.is_some());
        match actions {
            0 => return Err("exactly one of steps, script, or file must be set".into()),
            1 => {}
            _ => return Err("only one of steps, script, or file may be set".into()),
        }
        if let Some(file) = &self.file {
            if !portable_script_path(file) {
                return Err(format!("script file must be a relative path inside scripts/, found {}", file.display()));
            }
        }
        Ok(())
    }
}

impl TileDef {
    /// Checks id, api, script path and param defaults without compiling the script.
    pub fn validate(&self) -> std::result::Result<(), String> {
        if !valid_control_id(&self.id) {
            return Err(format!("invalid id `{}`: must match [a-z0-9-]+", self.id));
        }
        if self.api < 1 {
            return Err("api must be at least 1".into());
        }
        if !portable_script_path(&self.file) {
            return Err(format!("script file must be a relative path inside scripts/, found {}", self.file.display()));
        }
        for (name, spec) in &self.params {
            use serde_json::Value as V;
            let ok = matches!(
                (&spec.default, spec.r#type),
                (None, _) | (Some(V::String(_)), ParamType::String) | (Some(V::Number(_)), ParamType::Number) | (Some(V::Bool(_)), ParamType::Bool)
            );
            if !ok {
                return Err(format!("param `{name}` default doesn't match its type"));
            }
        }
        Ok(())
    }
}

/// Drops invalid tile defs with warnings, retaining the first duplicate id.
pub(super) fn retain_valid_tiles(tiles: &mut Vec<TileDef>) -> Vec<String> {
    let mut reasons = Vec::new();
    let mut seen = std::collections::HashSet::new();
    tiles.retain(|tile| {
        let reason = match tile.validate() {
            Err(reason) => reason,
            Ok(()) if !seen.insert(tile.id.clone()) => "duplicate id".into(),
            Ok(()) => return true,
        };
        reasons.push(format!("Tile `{}` skipped: {reason}", tile.id));
        false
    });
    reasons
}

impl Profile {
    /// Drops invalid controls with warnings, retaining the first duplicate id.
    pub fn validate_controls(&mut self) -> Vec<String> {
        let mut reasons = Vec::new();
        let mut seen = std::collections::HashSet::new();
        self.buttons.retain(|button| {
            if let Err(reason) = button.validate() {
                reasons.push(format!("Button `{}` skipped: {reason}", button.id));
                return false;
            }
            if !seen.insert(button.id.clone()) {
                reasons.push(format!("Button `{}` skipped: duplicate id", button.id));
                return false;
            }
            true
        });
        let valid: std::collections::HashSet<_> = self.buttons.iter().map(|button| button.id.as_str()).collect();
        let mut seen_bars = std::collections::HashSet::new();
        self.bars.retain(|bar| {
            if !valid_control_id(&bar.id) {
                reasons.push(format!("Bar `{}` skipped: invalid id, must match [a-z0-9-]+", bar.id));
                return false;
            }
            if !seen_bars.insert(bar.id.clone()) {
                reasons.push(format!("Bar `{}` skipped: duplicate id", bar.id));
                return false;
            }
            if let Some(missing) = bar.buttons.iter().find(|id| !valid.contains(id.as_str())) {
                reasons.push(format!("Bar `{}` skipped: references missing button `{missing}`", bar.id));
                return false;
            }
            true
        });
        reasons.extend(retain_valid_tiles(&mut self.tiles));
        reasons
    }
}

#[cfg(test)]
mod tests;
