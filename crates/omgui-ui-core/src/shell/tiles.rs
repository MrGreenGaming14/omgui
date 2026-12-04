//! Tile layout state (`state`), single-tab drag state (`drag`) and tile messages.

pub mod drag;
pub mod state;

pub use state::{Stack, Tiles};

use iced::mouse;
use iced::widget::pane_grid::{self, Pane};

pub const MIN_RATIO: f32 = 0.05;

pub const MAX_RATIO: f32 = 0.95;

#[derive(Debug, Clone)]
pub enum Msg {
    Drag(drag::Msg),
    Focus(Pane),
    Select(Pane, usize),
    Close(Pane, usize),
    Menu(Pane, Option<pane_grid::Axis>),
    DismissMenu(Pane),
    AddKind(Pane, String),
    Maximize(Pane),
    Reset,
    ToggleDock,
    Resize(pane_grid::Split, f32),
    StripWheel(Pane, mouse::ScrollDelta),
    ToggleLock,
}

/// Whether a message edits the tile layout; while the layout is locked these
/// are dropped so stale or cached gestures cannot rearrange panes.
pub fn edits_layout(msg: &Msg) -> bool {
    matches!(msg,
        Msg::Drag(_) | Msg::Close(..) | Msg::Menu(..) | Msg::AddKind(..)
        | Msg::Maximize(..) | Msg::Reset | Msg::ToggleDock | Msg::Resize(..))
}
