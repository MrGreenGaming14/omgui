//! The headless app runtime: the session library, the live sessions, their harnesses and the active project.

pub mod feed;
pub mod harnesses;
pub mod lifecycle;
pub mod session;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use loa_session::library::Library;

use crate::runtime::harnesses::Harnesses;
use crate::runtime::session::Sessions;

/// What a [`Runtime`] starts from.
pub struct RuntimeParts {
    pub library: Arc<Library>,
    pub harnesses: Harnesses,
    /// Public key of this node, written to `<session node>`.
    pub node: String,
    /// Directory new sessions run in.
    pub cwd: PathBuf,
    /// The active project new sessions join.
    pub project: Option<String>,
    /// Approval mode new sessions run in; `None` for the harness default.
    pub access: Option<String>,
}

/// The sessions, their library and harnesses, and the active project.
pub struct Runtime {
    library: Arc<Library>,
    harnesses: Harnesses,
    sessions: Sessions,
    node: String,
    cwd: PathBuf,
    project: Option<String>,
    access: Option<String>,
    /// The approval mode changed while a turn ran: the active session restarts once it ends.
    restart_for_access: bool,
    operations: lifecycle::Operations,
}

impl Runtime {
    pub fn new(parts: RuntimeParts) -> Self {
        let RuntimeParts { library, harnesses, node, cwd, project, access } = parts;
        Self { library, harnesses, sessions: Sessions::default(), node, cwd, project, access, restart_for_access: false, operations: lifecycle::Operations::default() }
    }

    pub fn library(&self) -> &Arc<Library> { &self.library }
    pub fn harnesses(&self) -> &Harnesses { &self.harnesses }
    pub fn harnesses_mut(&mut self) -> &mut Harnesses { &mut self.harnesses }
    pub fn sessions(&self) -> &Sessions { &self.sessions }
    pub fn sessions_mut(&mut self) -> &mut Sessions { &mut self.sessions }
    /// Directory new sessions run in.
    pub fn cwd(&self) -> &Path { &self.cwd }
    pub fn set_cwd(&mut self, cwd: PathBuf) { self.cwd = cwd }
    /// The active project new sessions join; projects group sessions, they are not folders.
    pub fn project(&self) -> Option<&str> { self.project.as_deref() }
    pub fn clear_project(&mut self) { self.project = None }
    /// Approval mode new sessions run in; `None` for the harness default.
    pub fn access(&self) -> Option<&str> { self.access.as_deref() }

    /// Makes `project` the active one, and `cwd`, when given, the folder new sessions run in.
    pub fn set_active(&mut self, project: String, cwd: Option<PathBuf>) {
        self.project = Some(project);
        if let Some(cwd) = cwd {
            self.cwd = cwd;
        }
    }

    /// Deletes the journals of the empty sessions [`session::recents`] found unless opened since; a note per failure.
    pub fn delete_empty(&self, empty: Vec<String>) -> Vec<String> {
        let closed = empty.into_iter().filter(|id| self.sessions.get(id).is_none());
        closed.filter_map(|id| self.library.delete(&id).err().map(|error| format!("Can't delete empty session {id}: {error}"))).collect()
    }
}

#[cfg(test)]
mod tests;
