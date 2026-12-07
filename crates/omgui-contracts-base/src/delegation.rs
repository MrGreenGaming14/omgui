use omgui_util::error::{Errc, Error, Result};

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
            _ => Err(Error::new(Errc::InvalidArgument, "unknown_access_level")),
        }
    }

    /// Choose an enforcement level the adapter actually supports. Empty support fails closed.
    pub fn for_child(self, requested: Option<Self>, supported: &[Self]) -> Result<Self> {
        let limit = requested.unwrap_or(self);
        if limit > self {
            return Err(Error::new(Errc::InvalidArgument, "access_escalation_denied"));
        }
        supported.iter().copied().filter(|level| *level <= limit).max()
            .ok_or_else(|| Error::new(Errc::Unsupported, "target_access_unsupported"))
    }

    pub fn can_cancel(self, subtree: impl IntoIterator<Item = Self>) -> bool {
        subtree.into_iter().all(|level| level <= self)
    }
}

/// Only exact, known native approval modes may confer delegation authority.
pub fn mode_access(harness: &str, mode: Option<&str>) -> AccessLevel {
    use AccessLevel::*;
    match (harness, mode) {
        ("omp", Some("yolo")) | ("antigravity", Some("auto")) => Full,
        ("omp", Some("write")) | ("antigravity", Some("accept-edits")) => Edits,
        ("omp", Some("always-ask" | "always-ask-cached") | None) | ("antigravity", Some("default")) => Ask,
        _ => ReadOnly,
    }
}

#[test]
fn antigravity_unknown_or_missing_modes_have_no_authority() {
    let modes = [None, Some("unknown"), Some("yolo"), Some("plan"), Some("default"), Some("accept-edits"), Some("auto")];
    use AccessLevel::*;
    assert_eq!(modes.map(|mode| mode_access("antigravity", mode)), [ReadOnly, ReadOnly, ReadOnly, ReadOnly, Ask, Edits, Full]);
    assert_eq!(mode_access("acp", Some("auto")), ReadOnly);
}

/// Validate a prospective child using the full ancestor chain, nearest first.
/// The caller is responsible for reading the counts and recording the child
/// within the same critical section.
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
    Err(Error::new(Errc::InvalidArgument, reason))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delegation_limit_boundaries() {
        let check = |chain: &[&str], child, siblings, total| {
            check_delegation_limits(chain, child, siblings, total, 3, 8, 32)
                .map_err(|error| error.msg)
        };
        assert_eq!(check(&["parent", "grandparent", "root"], "child", 7, 31), Ok(()));
        assert_eq!(check(&[], "child", 0, 0), Err("parent_not_active".into()));
        assert_eq!(check(&["parent", "root"], "root", 0, 0), Err("ancestor_loop".into()));
        assert_eq!(check(&["a", "b", "c", "d"], "child", 0, 0), Err("depth_exceeded".into()));
        assert_eq!(check(&["parent"], "child", 8, 31), Err("too_many_children".into()));
        assert_eq!(check(&["parent"], "child", 7, 32), Err("too_many_children".into()));
    }

    #[test]
    fn canonical_access_names_round_trip() {
        for (level, name) in AccessLevel::ALL.into_iter().zip(["read-only", "ask", "edits", "full"]) {
            assert_eq!(level.as_str(), name);
            assert_eq!(AccessLevel::parse(name).unwrap(), level);
        }
    }

    #[test]
    fn delegated_access_obeys_request_target_and_caller() {
        use AccessLevel::{Ask, Full, ReadOnly};
        let levels = AccessLevel::ALL;
        for (caller_index, caller) in levels.into_iter().enumerate() {
            for requested in std::iter::once(None).chain(levels.map(Some)) {
                let limit = requested.unwrap_or(caller);
                for mask in 0..(1 << levels.len()) {
                    let target: Vec<_> = levels.into_iter().enumerate()
                        .filter_map(|(index, level)| (mask & (1 << index) != 0).then_some(level)).collect();
                    let selected = caller.for_child(requested, &target);
                    if limit > caller {
                        assert_eq!(selected.unwrap_err().msg, "access_escalation_denied");
                    } else {
                        let highest = (0..=caller_index).rev()
                            .find(|index| levels[*index] <= limit && (mask & (1 << index)) != 0);
                        match highest {
                            Some(index) => assert_eq!(selected.unwrap(), levels[index]),
                            None => assert_eq!(selected.unwrap_err().msg, "target_access_unsupported"),
                        }
                    }
                }
            }
        }
        assert!(!Ask.can_cancel([ReadOnly, Full]));
        assert!(Ask.can_cancel([ReadOnly, Ask]));
        assert_eq!(Full.for_child(None, &[Ask]).unwrap().for_child(None, &levels).unwrap(), Ask);
    }
}
