//! The app frame ([`layout::State`]: sidebar, top bar, right panel, theme) and the command [`palette`].

pub mod layout;
pub mod palette;
pub mod sidebar;
pub mod topbar;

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

/// What the frame asks the app to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Intent {
    /// Navigation from the sidebar, the top bar crumb or the project tabs.
    Sidebar(SidebarIntent),
    /// Drop this project's tab; its sessions stay open.
    CloseProjectTab(String),
    DetachTab(String),
    ShowDetached(String),
    ReattachTab(String),
    /// The user picked a theme; persist it.
    SetTheme(loa_settings::app::ThemeRef),
    /// The active tokens changed to this generation; rebuild cached looks.
    ThemeChanged(u64),
}

/// Navigation, pin and project changes from the sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SidebarIntent {
    NewSession,
    OpenSession(String),
    OpenProject(String),
    OpenPeers,
    OpenTools,
    OpenUpdates,
    OpenUsage,
    OpenConfigs,
    OpenSettings,
    SetPinned { id: String, pinned: bool },
    SetProjectPinned { project: String, pinned: bool },
    DeleteSession(String),
    /// The `+` in the Projects header.
    NewProject,
    /// The `+` on a project's row: a new session in its folder.
    NewSessionIn(String),
    /// Ask to delete this project; its sessions are kept.
    DeleteProject(String),
    /// Move a session to a project, or out of every project with `None`.
    MoveSession { id: String, project: Option<String> },
}
