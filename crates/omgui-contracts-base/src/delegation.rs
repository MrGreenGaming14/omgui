use omgui_util_api::error::{Errc, Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AccessLevel {
    ReadOnly,
    Ask,
    Edits,
    Full,
}

impl AccessLevel {
    pub const ALL: [Self; 4] = [Self::ReadOnly, Self::Ask, Self::Edits, Self::Full];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::Ask => "ask",
            Self::Edits => "edits",
            Self::Full => "full",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "read-only" | "plan" => Ok(Self::ReadOnly),
            "ask" => Ok(Self::Ask),
            "edits" => Ok(Self::Edits),
            "full" => Ok(Self::Full),
            _ => Err(Error { code: Errc::InvalidArgument, message: "unknown_access_level".into() }),
        }
    }

    pub fn for_child(self, requested: Option<Self>, supported: &[Self]) -> Result<Self> {
        let limit = requested.unwrap_or(self);
        if limit > self {
            return Err(Error { code: Errc::InvalidArgument, message: "access_escalation_denied".into() });
        }
        supported.iter().copied().filter(|level| *level <= limit).max()
            .ok_or_else(|| Error { code: Errc::Unsupported, message: "target_access_unsupported".into() })
    }

    pub fn can_cancel(self, subtree: impl IntoIterator<Item = Self>) -> bool {
        subtree.into_iter().all(|level| level <= self)
    }
}

pub fn mode_access(harness: &str, mode: Option<&str>) -> AccessLevel {
    use AccessLevel::*;
    match (harness, mode) {
        ("omp", Some("yolo")) | ("antigravity", Some("auto"))
        | ("claude-code", Some("bypassPermissions")) | ("codex", Some("full")) => Full,
        ("omp", Some("write")) | ("antigravity", Some("accept-edits"))
        | ("claude-code", Some("acceptEdits" | "auto")) | ("codex", Some("auto")) => Edits,
        ("omp", Some("always-ask" | "always-ask-cached") | None) | ("antigravity", Some("default"))
        | ("claude-code", Some("default" | "dontAsk")) | ("codex", Some("ask")) => Ask,
        _ => ReadOnly,
    }
}

#[cfg(test)]
include!("delegation/mode_access_tests.rs");

pub fn check_delegation_limits(
    ancestors: &[&str], child: &str, live_siblings: usize, live_total: usize,
    max_depth: usize, max_children: usize, max_live: usize,
) -> Result<()> {
    let reason = if ancestors.is_empty() {
        "parent_not_active"
    } else if ancestors.contains(&child) {
        "ancestor_loop"
    } else if ancestors.len() > max_depth {
        "depth_exceeded"
    } else if live_siblings >= max_children || live_total >= max_live {
        "too_many_children"
    } else {
        return Ok(());
    };
    Err(Error { code: Errc::InvalidArgument, message: reason.into() })
}

#[cfg(test)]
mod tests;
