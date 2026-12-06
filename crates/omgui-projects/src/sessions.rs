use omgui_core::{Dom, Draft, ElementKind, Patch, attr};
use omgui_session::library::Library;
use omgui_util::error::{Errc, Error, Result};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SessionInfo {
    pub id: String,
    pub project: String,
    pub created: i64,
    pub last_active: i64,
    pub cwd: Option<String>,
    pub title: Option<String>,
}

impl SessionInfo {
    pub fn from_dom(dom: &Dom) -> Option<Self> {
        let root = dom.root()?;
        let title = omgui_contracts_base::session::title(dom);
        let created = root.int_attr(attr::CREATED).unwrap_or(0);
        let turns = dom.children_of_kind(root.id, ElementKind::Turn);
        let last_active = turns.flat_map(|t| [t.int_attr(attr::STARTED), t.int_attr(attr::ENDED)]).flatten().fold(created, i64::max);
        let (id, cwd) = (root.str_attr(attr::ID)?.to_owned(), root.str_attr(attr::CWD).map(str::to_owned));
        Some(Self { id, project: session_project(dom)?, created, last_active, cwd, title })
    }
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
        let this = self.clone();
        blocking(move || {
            let mut imported = HashMap::new();
            for id in this.library.ids()? {
                let Ok(Some(dom)) = this.load(&id) else { continue };
                let root = dom.root().filter(|root| root.str_attr(attr::HARNESS) == Some(harness));
                if let Some(native) = root.and_then(|root| root.str_attr(attr::NATIVE_ID)) {
                    imported.entry(native.to_owned()).or_insert(id);
                }
            }
            Ok(imported)
        })
        .await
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

    pub(crate) fn all(&self) -> Result<Vec<(SessionInfo, Arc<Dom>)>> {
        let mut out = Vec::new();
        for id in self.library.ids()? {
            match self.load(&id) {
                Ok(dom) => out.extend(dom.and_then(|dom| Some((SessionInfo::from_dom(&dom)?, dom)))),
                Err(error) => tracing::warn!(session = %id, %error, "skipping a session that can't be read"),
            }
        }
        Ok(out)
    }

    pub(crate) fn project(&self, project: &str) -> Result<Vec<(SessionInfo, Arc<Dom>)>> {
        let mut sessions = self.all()?;
        sessions.retain(|(info, _)| info.project == project);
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
