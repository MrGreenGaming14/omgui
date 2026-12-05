use std::collections::BTreeSet;

use crate::app::App;

pub const SEARCH_ID: &str = "omgui-sidebar-search";

pub const RECENTS_PAGE: usize = 50;

pub const PROJECT_SESSIONS: usize = 8;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum NodeFilter {
    #[default]
    All,
    Node(String),
}

impl NodeFilter {
    pub fn matches(&self, node: &str) -> bool { if let Self::Node(key) = self { key == node } else { true } }
}

#[derive(Debug, Default)]
pub struct State {
    pub pins: BTreeSet<String>,
    pub pinned_projects: BTreeSet<String>,
    pub query: String,
    pub machine: Option<NodeFilter>,
    pub filter: NodeFilter,
    pub pinned_order: Vec<String>,
    pub recent_order: Vec<String>,
    pub recents_pages: usize,
    pub show_delegated: bool,
    pub machines_open: bool,
    pub move_menu: Option<String>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Search(String),
    OpenPeers,
    ToggleMachines,
    PickMachine(NodeFilter),
    OpenSession(String),
    TogglePin(String),
    ToggleProjectPin(String),
    ShowMoreRecents,
    ShowDelegated(bool),
    ToggleMoveMenu(String),
    MoveTo { id: String, project: Option<String> },
    Delete(String),
    OpenProject(String),
    NewProject,
    NewChatIn(String),
    OpenNotes(String),
    AskDeleteProject(String),
}

impl State {
    pub fn recents_limit(&self) -> usize { RECENTS_PAGE * (self.recents_pages + 1) }
}

pub fn save_pin(app: &mut App, project: bool, key: &str, on: bool) {
    let set = |pins: &mut BTreeSet<String>| if on { pins.insert(key.to_owned()); } else { pins.remove(key); };
    let s = &mut app.shell.sidebar;
    set(if project { &mut s.pinned_projects } else { &mut s.pins });
    app.edit_config("pins", |config| set(if project { &mut config.pinned_projects } else { &mut config.pinned }));
}

pub fn order(app: &App) -> Vec<String> {
    let s = &app.shell.sidebar;
    s.pinned_order.iter().chain(&s.recent_order).cloned().collect()
}

/// Recomputes the pinned and recent session order (root-implemented, see [`crate::hooks::Hooks::reorder`]).
pub fn reorder(app: &mut App) { let reorder = crate::hooks::hooks(app).reorder; reorder(app) }
