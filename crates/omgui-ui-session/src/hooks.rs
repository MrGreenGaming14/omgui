//! What the root app plugs into the session feature: one capability table per concern, each registered
//! by the root in the [`App`] state map as a `&'static` table. Callers reach a table through its accessor
//! and call its functions directly, e.g. `(hooks::chat(app).unsent)(app, key, text)`.

mod chat;
mod configuration;
mod contributions;
mod decisions;
mod delegation;
mod jam;
mod lifecycle;
mod observers;
mod script;
mod tools;
mod workbench;

use std::path::PathBuf;

use iced::Element;
use omgui_ui_core::app::{App, Message};

pub use chat::{Chat, chat};
pub use configuration::{Configuration, configuration};
pub use contributions::{Contributions, contributions};
pub use decisions::{Decisions, decisions};
pub use delegation::{Delegation, delegation};
pub use jam::{Jam, JamPreview, jam};
pub use lifecycle::Lifecycle;
pub(crate) use lifecycle::lifecycle;
pub use observers::{Observers, observers};
pub use script::{Script, StartCommit, script};
pub use tools::{Tools, tools};
pub use workbench::{Workbench, workbench};

/// A file to open, with an optional 1-based line and column to put the cursor on.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FileRef {
    pub path: PathBuf,
    pub line: Option<usize>,
    pub column: Option<usize>,
}

type Chip = fn(&App) -> Option<Element<'_, Message>>;

/// The capability table `T`, which the root registers as a `&'static T`; the result doesn't borrow `app`.
fn capability<T: 'static>(app: &App) -> &'static T { *app.state::<&'static T>() }

/// Restores the window from the tray and opens the session whose notification was clicked.
#[cfg(windows)]
pub struct Notifications {
    pub open: fn(&mut App, omgui_bus::SessionId) -> iced::Task<Message>,
}

#[cfg(windows)]
pub fn notifications(app: &App) -> &'static Notifications { capability(app) }
