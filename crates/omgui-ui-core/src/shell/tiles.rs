//! Tile layout state (`state`), single-tab drag state (`drag`) and tile messages.

pub mod drag;
pub mod state;

pub use state::{ChatFirstGrid, Stack, Tiles};

use iced::mouse;
use iced::widget::pane_grid::{self, Direction, Pane};

pub const MIN_RATIO: f32 = 0.05;

pub const MAX_RATIO: f32 = 0.95;

pub const SIDE_QUESTIONS: &str = "btw";

/// The id prefix of per-file editor tabs, which are session-only and left out of saved layouts.
pub const EDITOR_PREFIX: &str = "editor:";

pub fn is_editor_tab(id: &str) -> bool { id.starts_with(EDITOR_PREFIX) }

/// A pinned Chat tab stores the journal id rather than the current session.
pub const SESSION_CHAT_PREFIX: &str = "chat.session:";

pub fn chat_session(tab: &str) -> Option<&str> { tab.strip_prefix(SESSION_CHAT_PREFIX).filter(|id| !id.is_empty()) }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    Add,
    Split(Direction),
    Replace,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Drag(drag::Msg),
    Focus(Pane),
    Select(Pane, usize),
    Close(Pane, usize),
    Menu(Pane, Option<pane_grid::Direction>),
    EditMenu(Pane, Edit),
    DismissMenu(Pane),
    AddKind(Pane, String),
    EditKind(Pane, Edit, String),
    HidePane(Pane),
    RestoreHidden,
    RevealHidden(String),
    MoveTile(Pane, Direction),
    ReorderTile(Pane, usize),
    SwapPane(Pane, Direction),
    ToggleArrange,
    Maximize(Pane),
    Reset,
    ToggleDock,
    Resize(pane_grid::Split, f32),
    StripWheel(Pane, mouse::ScrollDelta),
    RevealActive(Pane),
    ToggleLock,
}

/// Whether a message edits the tile layout; while the layout is locked these
/// are dropped so stale or cached gestures cannot rearrange panes.
pub fn edits_layout(msg: &Msg) -> bool {
    matches!(msg,
        Msg::Drag(_) | Msg::Close(..) | Msg::Menu(..) | Msg::EditMenu(..) | Msg::AddKind(..) | Msg::EditKind(..)
        | Msg::HidePane(..) | Msg::RestoreHidden | Msg::RevealHidden(..) | Msg::MoveTile(..) | Msg::ReorderTile(..)
        | Msg::SwapPane(..) | Msg::ToggleArrange | Msg::Maximize(..) | Msg::Reset | Msg::ToggleDock | Msg::Resize(..))
}

/// The ids of the tiles currently shown: the active tab of every visible
/// grid pane (in deterministic pane order, shadowed panes excluded) followed
/// by every detached tab window. Hidden dock stacks are not included, and a
/// tab present both inline and detached appears once.
pub fn shown_ids(app: &crate::app::App) -> Vec<String> {
    let tiles = &app.shell.tiles;
    let maximized = tiles.grid.maximized();
    let mut ids = Vec::new();
    for (pane, stack) in tiles.grid.panes.iter() {
        if maximized.is_some_and(|m| m != *pane) {
            continue;
        }
        if let Some(id) = stack.tabs.get(stack.active)
            && !ids.iter().any(|shown| shown == id)
        {
            ids.push(id.clone());
        }
    }
    for (_, what) in &app.shell.windows.detached {
        if let crate::shell::windows::Detached::Tab(tab) = what
            && !ids.iter().any(|shown| shown == tab)
        {
            ids.push(tab.clone());
        }
    }
    ids
}

