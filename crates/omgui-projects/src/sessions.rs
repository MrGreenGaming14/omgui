use omgui_core_api::{Dom, Draft, Patch, attr};
use omgui_core_api::projects::ProjectSessions;
use omgui_util_api::error::{Errc, Error, Result};
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) fn session_project(dom: &Dom) -> Option<String> {
    let project = dom.root()?.str_attr(attr::PROJECT)?.trim();
    (!project.is_empty()).then(|| project.to_owned())
}

pub(crate) fn is_excluded(dom: &Dom) -> bool {
    dom.root().and_then(|r| r.bool_attr(attr::EXCLUDED)) == Some(true)
}

pub(crate) fn exclude_draft(dom: &Dom, excluded: bool) -> Option<Draft> {
    let root = dom.root()?;
    (is_excluded(dom) != excluded).then(|| if excluded { Draft::set(root.id, attr::EXCLUDED, true) } else { Draft::clear(root.id, attr::EXCLUDED) })
}

pub(crate) fn not_found(session: &str) -> Error {
    omgui_util_api::error::err(Errc::NotFound, format!("session {session} not found"))
}

pub(crate) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work).await.map_err(omgui_task::join_error)?
}

#[derive(Clone)]
pub struct LiveSessions {
    pub(crate) library: Arc<dyn ProjectSessions>,
}

impl LiveSessions {
    pub fn new(library: Arc<impl ProjectSessions + 'static>) -> Self {
        Self { library }
    }

    pub async fn native_sessions(&self, harness: &'static str) -> Result<HashMap<String, String>> {
        let library = Arc::clone(&self.library);
        blocking(move || library.native_sessions(harness)).await
    }

    pub(crate) fn load(&self, session: &str) -> Result<Option<Arc<Dom>>> {
        match self.library.load(session) {
            Ok(dom) => Ok(Some(dom)),
            Err(e) if matches!(e.code, Errc::NotFound | Errc::InvalidArgument) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub(crate) fn get(&self, session: &str) -> Result<Arc<Dom>> {
        self.load(session)?.ok_or_else(|| not_found(session))
    }

    pub(crate) fn in_project(&self, project: &str, id: &str) -> Result<Arc<Dom>> {
        let dom = self.get(id)?;
        match session_project(&dom) {
            Some(p) if p == project => Ok(dom),
            _ => Err(not_found(id)),
        }
    }

    pub(crate) fn commit(&self, session: &str, draft: Draft) -> Result<Patch> {
        self.library.commit(session, draft)
    }
}
