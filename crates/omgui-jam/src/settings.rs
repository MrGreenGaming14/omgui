use omgui_settings_api::selector::{Selector, THINKING_LEVELS};
use omgui_util_api::error::{Errc, Error, Result};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct JamOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_dir: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub graph_dirs: Option<Vec<PathBuf>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub program_timeout_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub concurrency: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_live: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest_items: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest_interval_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_prompt_titles: Option<usize>,
}

pub const JAM_MAX_DEPTH: usize = 8;

const JAM_PROJECT_DIR: &str = ".omp/jams";
const JAM_PERMISSIONS: &str = "ask";
const JAM_DIGEST_ITEMS: usize = 10;
const JAM_DIGEST_INTERVAL_SECS: u64 = 600;
const JAM_FIRST_PROMPT_TITLES: usize = 20;

pub fn jam_overrides_empty(value: &JamOverrides) -> bool { *value == JamOverrides::default() }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct JamSettings {
    pub permissions: String,
    pub project_dir: PathBuf,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub graph_dirs: Vec<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub program_timeout_secs: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub concurrency: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_live: Option<usize>,
    pub max_depth: usize,
    pub digest_items: usize,
    pub digest_interval_secs: u64,
    pub first_prompt_titles: usize,
}

impl Default for JamSettings {
    fn default() -> Self {
        Self {
            permissions: JAM_PERMISSIONS.into(),
            project_dir: JAM_PROJECT_DIR.into(),
            graph_dirs: Vec::new(),
            model: None,
            effort: None,
            program_timeout_secs: Self::DEFAULT_PROGRAM_TIMEOUT_SECS,
            concurrency: None,
            max_live: None,
            max_depth: Self::DEFAULT_MAX_DEPTH,
            digest_items: JAM_DIGEST_ITEMS,
            digest_interval_secs: JAM_DIGEST_INTERVAL_SECS,
            first_prompt_titles: JAM_FIRST_PROMPT_TITLES,
        }
    }
}

impl JamSettings {
    pub const DEFAULT_MAX_DEPTH: usize = 4;
    pub const DEFAULT_PROGRAM_TIMEOUT_SECS: u64 = 600;

    pub fn is_default(&self) -> bool {
        self.permissions == JAM_PERMISSIONS && self.project_dir == Path::new(JAM_PROJECT_DIR)
            && self.graph_dirs.is_empty() && self.model.is_none() && self.effort.is_none()
            && self.program_timeout_secs == Self::DEFAULT_PROGRAM_TIMEOUT_SECS && self.concurrency.is_none() && self.max_live.is_none()
            && self.max_depth == Self::DEFAULT_MAX_DEPTH && self.digest_items == JAM_DIGEST_ITEMS && self.first_prompt_titles == JAM_FIRST_PROMPT_TITLES
            && self.digest_interval_secs == JAM_DIGEST_INTERVAL_SECS
    }

    pub fn with(&self, overrides: &JamOverrides) -> Self {
        Self {
            permissions: self.permissions.clone(),
            project_dir: overrides.project_dir.as_ref().unwrap_or(&self.project_dir).clone(),
            graph_dirs: overrides.graph_dirs.as_ref().unwrap_or(&self.graph_dirs).clone(),
            model: overrides.model.as_ref().or(self.model.as_ref()).cloned(),
            effort: overrides.effort.as_ref().or(self.effort.as_ref()).cloned(),
            program_timeout_secs: overrides.program_timeout_secs.unwrap_or(self.program_timeout_secs),
            concurrency: overrides.concurrency.or(self.concurrency),
            max_live: overrides.max_live.or(self.max_live),
            max_depth: overrides.max_depth.unwrap_or(self.max_depth),
            digest_items: overrides.digest_items.unwrap_or(self.digest_items),
            digest_interval_secs: overrides.digest_interval_secs.unwrap_or(self.digest_interval_secs),
            first_prompt_titles: overrides.first_prompt_titles.unwrap_or(self.first_prompt_titles),
        }
    }
}

fn invalid(key: impl Into<String>, reason: impl Into<String>) -> Error {
    omgui_util_api::error::err(Errc::InvalidArgument, format!("`{}` {}", key.into(), reason.into()))
}

impl JamSettings {
    pub fn validate(&self) -> Result<()> {
        JamCheck {
            project_dir: Some(&self.project_dir),
            graph_dirs: Some(&self.graph_dirs),
            model: self.model.as_deref(),
            effort: self.effort.as_deref(),
            program_timeout_secs: Some(self.program_timeout_secs),
            concurrency: self.concurrency,
            max_live: self.max_live,
            max_depth: Some(self.max_depth),
            digest_items: Some(self.digest_items),
            digest_interval_secs: Some(self.digest_interval_secs),
            first_prompt_titles: Some(self.first_prompt_titles),
        }.validate()
    }
}

pub fn validate_jam_overrides(jam_overrides: &JamOverrides) -> Result<()> {
    JamCheck {
        project_dir: jam_overrides.project_dir.as_deref(),
        graph_dirs: jam_overrides.graph_dirs.as_deref(),
        model: jam_overrides.model.as_deref(),
        effort: jam_overrides.effort.as_deref(),
        program_timeout_secs: jam_overrides.program_timeout_secs,
        concurrency: jam_overrides.concurrency,
        max_live: jam_overrides.max_live,
        max_depth: jam_overrides.max_depth,
        digest_items: jam_overrides.digest_items,
        digest_interval_secs: jam_overrides.digest_interval_secs,
        first_prompt_titles: jam_overrides.first_prompt_titles,
    }.validate()
}

struct JamCheck<'a> {
    project_dir: Option<&'a Path>,
    graph_dirs: Option<&'a [PathBuf]>,
    model: Option<&'a str>,
    effort: Option<&'a str>,
    program_timeout_secs: Option<u64>,
    concurrency: Option<usize>,
    max_live: Option<usize>,
    max_depth: Option<usize>,
    digest_items: Option<usize>,
    digest_interval_secs: Option<u64>,
    first_prompt_titles: Option<usize>,
}

impl JamCheck<'_> {
    fn validate(self) -> Result<()> {
        if self.project_dir.is_some_and(|path| {
            path.as_os_str().is_empty() || !path.components().all(|part| matches!(part, Component::CurDir | Component::Normal(_)))
        }) {
            return Err(invalid("jam.project_dir", "must be a non-empty project-relative path without `..`"));
        }
        for (i, path) in self.graph_dirs.into_iter().flatten().enumerate() {
            if !path.is_absolute() && path.strip_prefix("~").is_err() {
                return Err(invalid(format!("jam.graph_dirs[{i}]"), "must be an absolute path or start with `~/`"));
            }
        }
        if let Some(model) = self.model {
            Selector::parse(model).map_err(|error| invalid("jam.model", error.message))?;
        }
        if let Some(effort) = self.effort
            && !THINKING_LEVELS.contains(&effort)
        {
            return Err(invalid("jam.effort", format!("unknown thinking level `{effort}`")));
        }
        if self.program_timeout_secs.is_some_and(|n| n == 0 || n > u64::MAX / 1000) {
            return Err(invalid("jam.program_timeout_secs", "must be a positive timeout in seconds representable in milliseconds"));
        }
        if self.digest_interval_secs.is_some_and(|n| !(1..=86_400).contains(&n)) {
            return Err(invalid("jam.digest_interval_secs", "must be between 1 and 86400"));
        }
        for (key, n) in [("jam.concurrency", self.concurrency), ("jam.max_live", self.max_live)] {
            if n == Some(0) {
                return Err(invalid(key, "must be at least 1"));
            }
        }
        for (key, n, min, max) in [
            ("jam.max_depth", self.max_depth, 1, JAM_MAX_DEPTH),
            ("jam.digest_items", self.digest_items, 1, 50),
            ("jam.first_prompt_titles", self.first_prompt_titles, 0, 100),
        ] {
            if n.is_some_and(|n| !(min..=max).contains(&n)) {
                return Err(invalid(key, format!("must be between {min} and {max}")));
            }
        }
        Ok(())
    }
}

#[cfg(test)] mod tests;
