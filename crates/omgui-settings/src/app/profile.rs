use serde::{Deserialize, Serialize};

/// A layout tree node. One variant of `Tile` is serialized per node; serde's
/// `untagged` discriminates on the present keys.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Tile {
    /// A split of the available space, side by side (`Row`) or stacked
    /// (`Column`).
    Split {
        split: Axis,
        ratio: f32,
        a: Box<Tile>,
        b: Box<Tile>,
    },
    /// A stack of tab ids; the active tab index defaults to 0.
    Stack {
        tabs: Vec<String>,
        #[serde(default)]
        active: usize,
    },
}

/// The direction of a split, in layout terms: `Row` = side by side
/// (pane_grid `Axis::Vertical`), `Column` = stacked (pane_grid
/// `Axis::Horizontal`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
    Row,
    Column,
}

/// A stack hidden from the grid, with enough information to put it back next
/// to the same sibling at the same side and ratio.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HiddenStack {
    pub tabs: Vec<String>,
    pub active: usize,
    /// A tab id of the surviving sibling stack to anchor the restore to.
    pub beside: String,
    /// The last tab id of the surviving sibling when it spans a subtree,
    /// anchoring the restore to the sibling's far edge. Omitted when the
    /// sibling is a single stack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beside_end: Option<String>,
    pub axis: Axis,
    /// `true` when the hidden stack sat after the sibling (right/bottom).
    pub after: bool,
    pub ratio: f32,
}

/// A tab popped out into its own OS window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowTab {
    pub tab: String,
    pub width: f32,
    pub height: f32,
}

/// The serialized tile layout. `hidden` and `windows` default to empty.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Layout {
    pub main: Tile,
    #[serde(default)]
    pub hidden: Vec<HiddenStack>,
    #[serde(default)]
    pub windows: Vec<WindowTab>,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            main: Tile::Split {
                split: Axis::Row,
                ratio: 0.19,
                a: Box::new(Tile::Stack {
                    tabs: vec!["sidebar".to_owned()],
                    active: 0,
                }),
                b: Box::new(Tile::Split {
                    split: Axis::Row,
                    ratio: 0.70,
                    a: Box::new(Tile::Stack {
                        tabs: vec!["chat".to_owned()],
                        active: 0,
                    }),
                    b: Box::new(Tile::Stack {
                        tabs: vec![
                            "diff".to_owned(),
                            "files".to_owned(),
                            "terminal".to_owned(),
                            "tools".to_owned(),
                        ],
                        active: 0,
                    }),
                }),
            },
            hidden: Vec::new(),
            windows: Vec::new(),
        }
    }
}
