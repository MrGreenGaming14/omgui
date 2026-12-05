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
mod tests {
    use std::path::PathBuf;

    use super::*;
    use super::super::Bar;

    fn button(id: &str, steps: &[&str], script: Option<&str>, file: Option<&str>) -> Button {
        Button {
            id: id.into(), label: id.into(), icon: None, tooltip: None,
            keys: None, icon_only: false,
            steps: steps.iter().map(|s| s.to_string()).collect(),
            script: script.map(str::to_owned),
            file: file.map(PathBuf::from),
        }
    }

    fn bar(id: &str, buttons: &[&str]) -> Bar {
        Bar { id: id.into(), place: super::super::Place::Topbar, buttons: buttons.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn valid_control_id_accepts_lowercase_digits_and_dashes_only() {
        for id in ["a", "abc", "a-b0", "0", "-", "a-b-c123"] {
            assert!(valid_control_id(id), "{id:?}");
        }
        for id in ["", "A", "a b", "a_b", "a.b", "ü", "a\nb"] {
            assert!(!valid_control_id(id), "{id:?}");
        }
    }

    #[test]
    fn button_validate_requires_a_valid_id_and_exactly_one_action() {
        let steps: &[&str] = &["notify: x"];
        for (id, steps, script, file, reason) in [
            ("Bad Id", steps, None, None, "invalid id"),
            ("none", &[], None, None, "exactly one"),
            ("both", steps, Some("  "), Some("x.rhai"), "only one"),
            ("steps-script", steps, Some("x"), None, "only one"),
            ("script-file", &[], Some("x"), Some("x.rhai"), "only one"),
            ("blank-script", &[], Some("   "), None, "exactly one"),
        ] {
            assert!(button(id, steps, script, file).validate().unwrap_err().contains(reason), "{id}");
        }
        assert_eq!(button("ok", steps, None, None).validate(), Ok(()));
    }

    #[test]
    fn button_validate_rejects_nonportable_script_paths() {
        assert_eq!(button("f", &[], None, Some("scripts/x.rhai")).validate(), Ok(()));
        assert_eq!(button("f", &[], None, Some("deep/nested/x.rhai")).validate(), Ok(()));
        for file in [
            "", "/etc/evil.rhai", "x/../evil.rhai", "../evil.rhai", "./evil.rhai",
            // Windows drive/UNC forms must be rejected on every OS.
            r"C:\evil.rhai", r"C:evil.rhai", r"\\server\share\evil.rhai",
        ] {
            let err = button("f", &[], None, Some(file)).validate().unwrap_err();
            assert!(err.contains("relative path inside scripts/"), "{file:?}: {err}");
        }
    }

    #[test]
    fn validate_controls_skips_bad_entries_with_reasons_and_keeps_the_rest() {
        let mut profile = Profile::default();
        profile.buttons = vec![
            button("bad id", &["notify: x"], None, None),
            button("dup", &["notify: x"], None, None),
            button("dup", &["notify: y"], None, None),
            button("both", &["notify: x"], Some("x"), None),
            button("evil", &[], None, Some("../../evil.rhai")),
            button("absent", &[], None, Some("absent.rhai")), // compile fails, still valid
            button("keep", &["notify: x"], None, None),
        ];
        profile.bars = vec![
            bar("ok", &["dup", "keep"]),
            bar("dangling", &["dup", "missing"]),
            bar("Bad Bar", &["keep"]),
            bar("ok2", &["keep"]),
            bar("ok", &["keep"]),
        ];
        let reasons = profile.validate_controls();
        assert_eq!(reasons.len(), 7, "{reasons:?}");
        assert!(reasons.contains(&"Button `bad id` skipped: invalid id `bad id`: must match [a-z0-9-]+".to_owned()));
        assert!(reasons.contains(&"Button `dup` skipped: duplicate id".to_owned()));
        assert!(reasons.contains(&"Button `both` skipped: only one of steps, script, or file may be set".to_owned()));
        assert!(reasons.iter().any(|r| r.contains("Button `evil` skipped") && r.contains("relative path inside scripts/")));
        assert!(reasons.contains(&"Bar `dangling` skipped: references missing button `missing`".to_owned()));
        assert!(reasons.contains(&"Bar `Bad Bar` skipped: invalid id, must match [a-z0-9-]+".to_owned()));
        assert!(reasons.contains(&"Bar `ok` skipped: duplicate id".to_owned()));
        assert_eq!(profile.buttons.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["dup", "absent", "keep"]);
        assert_eq!(profile.bars.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["ok", "ok2"]);
        assert_eq!(profile.bars[0].buttons, ["dup", "keep"]);
        assert_eq!(profile.bars[1].buttons, ["keep"]);
    }
}
