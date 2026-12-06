use std::fmt;

use omgui_util::error::Result;

use super::files::invalid;

pub const EFFORTS: [&str; 6] = ["off", "minimal", "low", "medium", "high", "xhigh"];

pub const THINKING_LEVELS: [&str; 9] = ["off", "minimal", "low", "medium", "high", "xhigh", "max", "auto", "inherit"];

/// omp's built-in chat and model-kind roles.
pub const BUILTIN_ROLES: [&str; 16] = [
    "default", "smol", "slow", "vision", "plan", "commit", "tiny", "memory", "task", "advisor", "widget",
    "image", "web", "speech", "dictation", "judge",
];

pub fn validate_role_name(role: &str) -> Result<()> {
    if role.is_empty() || !role.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err(invalid("role", format!("`{role}` must be letters, digits, `_` or `-`")));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selector {
    Model { model: String, thinking: Option<String> },
    Role { role: String, thinking: Option<String> },
}

impl Selector {
    /// Parse a selector that will be forwarded unchanged as a launch argument.
    pub fn parse_launch(text: &str) -> Result<Self> {
        if text.len() > 256 || text.starts_with('-') || text.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(invalid("selector", "must be at most 256 bytes, contain no whitespace or control characters, and not start with `-`"));
        }
        Self::parse(text)
    }

    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim();
        let (body, thinking) = match text.rsplit_once(':') {
            Some((body, level)) if THINKING_LEVELS.contains(&level) => (body, Some(level.to_owned())),
            _ => (text, None),
        };
        let selector = match body.strip_prefix('@') {
            Some(role) => Self::Role { role: role.to_owned(), thinking },
            None => Self::Model { model: body.to_owned(), thinking },
        };
        selector.validate()?;
        Ok(selector)
    }

    pub fn model_name(&self) -> Option<&str> {
        if let Self::Model { model, .. } = self { Some(model) } else { None }
    }

    pub fn thinking(&self) -> Option<&str> {
        let (Self::Model { thinking, .. } | Self::Role { thinking, .. }) = self;
        thinking.as_deref()
    }

    pub fn validate(&self) -> Result<()> {
        let (name, thinking) = match self {
            Self::Model { model, thinking } => (model, thinking),
            Self::Role { role, thinking } => {
                validate_role_name(role)?;
                (role, thinking)
            }
        };
        if name.is_empty() || name.chars().any(|c| c.is_whitespace() || c.is_control() || c == ',') {
            return Err(invalid("selector", format!("`{name}` must be non-empty without spaces or commas")));
        }
        match thinking {
            Some(level) if !THINKING_LEVELS.contains(&level.as_str()) => Err(invalid("selector", format!("unknown thinking level `{level}`"))),
            _ => Ok(()),
        }
    }
}

impl fmt::Display for Selector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (prefix, name, thinking) = match self {
            Self::Model { model, thinking } => ("", model, thinking),
            Self::Role { role, thinking } => ("@", role, thinking),
        };
        write!(f, "{prefix}{name}")?;
        thinking.as_ref().map_or(Ok(()), |t| write!(f, ":{t}"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModelRef {
    pub provider: String,
    pub id: String,
}

impl ModelRef {
    pub fn new(provider: impl Into<String>, id: impl Into<String>) -> Self { Self { provider: provider.into(), id: id.into() } }
    pub fn split(selector: &str) -> Option<(&str, &str)> { selector.split_once('/').filter(|(provider, id)| !provider.is_empty() && !id.is_empty()) }
    pub fn parse(selector: &str) -> Option<Self> { Self::split(selector).map(|(provider, id)| Self::new(provider, id)) }
    pub fn selector(&self) -> String { self.to_string() }
}

impl fmt::Display for ModelRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{}/{}", self.provider, self.id) }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelInfo { pub model: ModelRef, pub name: String, pub provider_name: String }

impl ModelInfo {
    pub fn display_name(&self) -> &str { if self.name.is_empty() { &self.model.id } else { &self.name } }
    pub fn provider_display_name(&self) -> &str { if self.provider_name.is_empty() { &self.model.provider } else { &self.provider_name } }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleAssignment { pub role: String, pub model: ModelRef }

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Catalog { pub models: Vec<ModelInfo>, pub roles: Vec<RoleAssignment> }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selectors_and_model_refs_round_trip() {
        for text in ["@slow", "provider/model:high", "provider/vendor/model"] {
            assert_eq!(Selector::parse(text).unwrap().to_string(), text);
        }
        for bad in ["", "a/b c", "@", "@a b", "a,b"] {
            assert!(Selector::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(ModelRef::parse("openrouter/vendor/model"), Some(ModelRef::new("openrouter", "vendor/model")));
        assert!(["model", "/model", "provider/"].iter().all(|s| ModelRef::split(s).is_none()));
    }
}
