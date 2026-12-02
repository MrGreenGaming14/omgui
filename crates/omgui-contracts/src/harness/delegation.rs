use omgui_util::error::{Errc, Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AccessLevel {
    ReadOnly,
    Ask,
    Edits,
    Full,
}

impl AccessLevel {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delegated_access_obeys_request_target_and_caller() {
        use AccessLevel::{Ask, Edits, Full, ReadOnly};
        let levels = [ReadOnly, Ask, Edits, Full];
        for (caller_index, caller) in levels.into_iter().enumerate() {
            for requested in std::iter::once(None).chain(levels.map(Some)) {
                let limit = requested.unwrap_or(caller);
                for mask in 0..16 {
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
