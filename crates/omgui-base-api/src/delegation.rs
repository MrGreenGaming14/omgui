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

#[cfg(test)]
mod tests;
