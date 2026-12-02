//! Live validation of profile controls (#489): button ids, action shape and
//! script-file path constraints, plus bar references. Structural checks only:
//! buttons whose programs would fail to compile are retained so the UI can
//! keep showing their alert.

use std::path::{Component, Path};

use super::{Button, Profile};

/// Whether `id` is a valid control id: nonempty lowercase `[a-z0-9-]+`.
pub fn valid_control_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Whether `file` is a portable relative script path: nonempty, with no
/// absolute/traversal/drive/UNC components (mirrors the compiler's
/// `resolve_script_file` constraints; existence is checked at compile time).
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
    /// Validates this button's id, action shape and script-file path without
    /// touching any program compilation: a button may fail to compile and
    /// still be a valid control (its error is surfaced as an alert).
    pub fn validate(&self) -> std::result::Result<(), String> {
        if !valid_control_id(&self.id) {
            return Err(format!("invalid id `{}`: must match [a-z0-9-]+", self.id));
        }
        let has_steps = !self.steps.is_empty();
        let has_script = self.script.as_deref().is_some_and(|script| !script.trim().is_empty());
        let has_file = self.file.is_some();
        match (has_steps, has_script, has_file) {
            (false, false, false) => return Err("exactly one of steps, script, or file must be set".into()),
            (true, true, _) | (true, _, true) | (_, true, true) => {
                return Err("only one of steps, script, or file may be set".into());
            }
            _ => {}
        }
        if let Some(file) = &self.file {
            if !portable_script_path(file) {
                return Err(format!("script file must be a relative path inside scripts/, found {}", file.display()));
            }
        }
        Ok(())
    }
}

impl Profile {
    /// Skips invalid controls with a reason for each, keeping the profile
    /// usable: bad buttons and bars are dropped in place, leaving the first of
    /// duplicate ids and only bars whose button references all survive. Do not
    /// use this to gate saving; it only sanitizes the live profile.
    pub fn validate_controls(&mut self) -> Vec<String> {
        let mut reasons = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut buttons = Vec::with_capacity(self.buttons.len());
        for button in self.buttons.drain(..) {
            if let Err(reason) = button.validate() {
                reasons.push(format!("Button `{}` skipped: {reason}", button.id));
                continue;
            }
            if !seen.insert(button.id.clone()) {
                reasons.push(format!("Button `{}` skipped: duplicate id", button.id));
                continue;
            }
            buttons.push(button);
        }
        self.buttons = buttons;
        let valid: std::collections::HashSet<_> = self.buttons.iter().map(|button| button.id.clone()).collect();
        let mut seen_bars = std::collections::HashSet::new();
        let mut bars = Vec::with_capacity(self.bars.len());
        for bar in self.bars.drain(..) {
            if !valid_control_id(&bar.id) {
                reasons.push(format!("Bar `{}` skipped: invalid id, must match [a-z0-9-]+", bar.id));
                continue;
            }
            if !seen_bars.insert(bar.id.clone()) {
                reasons.push(format!("Bar `{}` skipped: duplicate id", bar.id));
                continue;
            }
            if let Some(missing) = bar.buttons.iter().find(|id| !valid.contains(*id)) {
                reasons.push(format!("Bar `{}` skipped: references missing button `{missing}`", bar.id));
                continue;
            }
            bars.push(bar);
        }
        self.bars = bars;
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
        let mut bad_id = button("Bad Id", &["notify: x"], None, None);
        assert!(bad_id.validate().unwrap_err().contains("invalid id"));
        bad_id.id = "good".into();

        assert_eq!(button("none", &[], None, None).validate().unwrap_err(), "exactly one of steps, script, or file must be set");
        assert!(button("both", &["notify: x"], Some("  "), Some("x.rhai")).validate().unwrap_err().contains("only one"));
        assert!(button("steps-script", &["notify: x"], Some("x"), None).validate().unwrap_err().contains("only one"));
        assert!(button("script-file", &[], Some("x"), Some("x.rhai")).validate().unwrap_err().contains("only one"));
        assert_eq!(button("ok", &["notify: x"], None, None).validate(), Ok(()));
        assert_eq!(button("blank-script", &[], Some("   "), None).validate().unwrap_err(), "exactly one of steps, script, or file must be set");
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
