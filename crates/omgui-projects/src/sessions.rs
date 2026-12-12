use omgui_core::{Dom, Draft, Patch, attr};
use omgui_session::library::{Library, ProjectMember};
use omgui_util::error::{Errc, Error, Result};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SessionInfo {
    pub id: String,
    pub created: i64,
    pub last_active: i64,
    pub cwd: Option<String>,
    pub title: Option<String>,
}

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
    Error::new(Errc::NotFound, format!("session {session} not found"))
}

pub(crate) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work).await?
}

#[derive(Clone)]
pub struct LiveSessions {
    library: Arc<Library>,
}

impl LiveSessions {
    pub fn new(library: Arc<Library>) -> Self {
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

    pub(crate) fn members(&self, project: Option<&str>) -> Result<Vec<Arc<ProjectMember>>> {
        self.library.project_members(project)
    }

    pub(crate) fn project(&self, project: &str) -> Result<Vec<(SessionInfo, Arc<Dom>)>> {
        let mut sessions = Vec::new();
        for member in self.members(Some(project))? {
            let dom = match self.load(&member.id) {
                Ok(Some(dom)) => dom,
                Ok(None) => continue,
                Err(error) => {
                    tracing::warn!(session = %member.id, %error, "skipping a session that can't be read");
                    continue;
                }
            };
            // A move or journal replacement may have raced the catalog scan.
            let Some(ProjectMember { id, project: name, created, last_active, cwd, .. }) = ProjectMember::from_dom(&dom) else { continue };
            if id != member.id || name.trim() != project { continue; }
            let title = omgui_contracts_base::session::title(&dom);
            sessions.push((SessionInfo { id, created, last_active, cwd, title }, dom));
        }
        sessions.sort_by(|(a, _), (b, _)| b.created.cmp(&a.created).then_with(|| a.id.cmp(&b.id)));
        Ok(sessions)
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
