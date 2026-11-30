//! The app frame ([`layout::State`]: sidebar, top bar, right panel, theme) and the command [`palette`].

pub mod layout;
pub mod palette;
pub mod sidebar;

pub use layout::{Message, State};
pub use loa_contracts::session::SessionSummary;

/// The sidebar footer's usage meter: the used share (0 to 1) of the tightest limit and its window, e.g. "7d".
#[derive(Clone, Debug, PartialEq)]
pub struct UsageMeter {
    pub fraction: f32,
    pub label: String,
}

/// Which machine's sessions the sidebar lists.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum NodeFilter {
    #[default]
    All,
    Node(String),
}

impl NodeFilter {
    pub fn matches(&self, node: &str) -> bool { if let Self::Node(key) = self { key == node } else { true } }
}

/// A machine the sidebar lists sessions of: `key` as written in `<session node>`; `local` is this one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeStatus {
    pub key: String,
    pub name: String,
    pub online: bool,
    pub local: bool,
}
