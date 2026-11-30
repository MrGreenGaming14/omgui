//! Every session of this node: live ones through their bus writer, the rest from their journal, opened only while
//! read or written. Stored DOMs are cached by journal sequence, so listing a project doesn't replay unchanged journals.

use loa_bus::{Bus, Listing, Store};
use loa_core::{Dom, Draft, ElementKind, Patch, PatchSink, Role, attr, now_ms};
use loa_util::LockExt;
use loa_util::error::{Errc, Error, Result};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// What a project listing knows about a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SessionInfo {
    pub id: String,
    pub project: String,
    /// Unix ms; `last_active` is the latest turn start or end, else `created`.
    pub created: i64,
    pub last_active: i64,
    pub cwd: Option<String>,
    /// The `<session title>`, else the first line of the first user prompt.
    pub title: Option<String>,
}

impl SessionInfo {
    /// `None` without a `<session id>` or a project.
    pub fn from_dom(dom: &Dom) -> Option<Self> {
        let root = dom.root()?;
        let title = root.str_attr(attr::TITLE).map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned).or_else(|| {
            let user = Some(Role::User.as_str());
            let prompt = dom.iter().find(|n| n.kind == ElementKind::Message && n.str_attr(attr::ROLE) == user)?;
            Some(loa_util::text::first_line(&prompt.text, 60)).filter(|t| !t.is_empty())
        });
        let created = root.int_attr(attr::CREATED).unwrap_or(0);
        let turns = dom.children_of_kind(root.id, ElementKind::Turn);
        let last_active = turns.flat_map(|t| [t.int_attr(attr::STARTED), t.int_attr(attr::ENDED)]).flatten().fold(created, i64::max);
        let (id, cwd) = (root.str_attr(attr::ID)?.to_owned(), root.str_attr(attr::CWD).map(str::to_owned));
        Some(Self { id, project: session_project(dom)?, created, last_active, cwd, title })
    }
}

/// The session's `<session project>`, trimmed. Its working directory does not name one.
pub(crate) fn session_project(dom: &Dom) -> Option<String> {
    let project = dom.root()?.str_attr(attr::PROJECT)?.trim();
    (!project.is_empty()).then(|| project.to_owned())
}

pub(crate) fn is_excluded(dom: &Dom) -> bool {
    dom.root().and_then(|r| r.bool_attr(attr::EXCLUDED)) == Some(true)
}

/// The draft that sets the exclude toggle, `None` when it already has that value.
pub(crate) fn exclude_draft(dom: &Dom, excluded: bool) -> Option<Draft> {
    let root = dom.root()?;
    (is_excluded(dom) != excluded).then(|| if excluded { Draft::set(root.id, attr::EXCLUDED, true) } else { Draft::clear(root.id, attr::EXCLUDED) })
}

pub(crate) fn not_found(session: &str) -> Error {
    Error::new(Errc::NotFound, format!("session {session} not found"))
}

/// Runs `work` off the async runtime.
pub(crate) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work).await?
}

/// Every session of this node, live or stored. Cheap to clone.
#[derive(Clone)]
pub struct LiveSessions {
    bus: Arc<Bus>,
    store: Store,
    /// Stored sessions by id with the journal sequence they were loaded at.
    cache: Arc<Mutex<HashMap<String, (u64, Arc<Dom>)>>>,
}

impl LiveSessions {
    pub fn new(bus: Arc<Bus>, store: Store) -> Self {
        Self { bus, store, cache: Arc::default() }
    }

    /// Native IDs already in Loa (to Loa ids), including chats that have not been assigned to a project.
    pub async fn native_sessions(&self, harness: &'static str) -> Result<HashMap<String, String>> {
        let this = self.clone();
        blocking(move || {
            let mut imported = HashMap::new();
            for listing in this.store.list()? {
                let Listing::Session(info) = listing else { continue };
                let Ok(Some(dom)) = this.load(&info.id) else { continue };
                let root = dom.root().filter(|root| root.str_attr(attr::HARNESS) == Some(harness));
                if let Some(native) = root.and_then(|root| root.str_attr(attr::NATIVE_ID)) {
                    imported.entry(native.to_owned()).or_insert(info.id);
                }
            }
            Ok(imported)
        })
        .await
    }

    fn live(&self, session: &str) -> Option<Arc<Dom>> {
        self.bus.get(session).map(|writer| Arc::new(writer.with_dom(Dom::clone)))
    }

    /// `Ok(None)` when the session doesn't exist.
    pub(crate) fn load(&self, session: &str) -> Result<Option<Arc<Dom>>> {
        if let Some(dom) = self.live(session) {
            return Ok(Some(dom));
        }
        let seq = match self.store.inspect(session) {
            Ok(info) => info.last_seq,
            Err(e) if matches!(e.code, Errc::NotFound | Errc::InvalidArgument) => return Ok(None),
            Err(e) => return self.live(session).map(Some).ok_or(e),
        };
        if let Some((_, dom)) = self.cache.locked().get(session).filter(|(at, _)| *at == seq) {
            return Ok(Some(dom.clone()));
        }
        let dom = match self.store.read(session) {
            Ok(dom) => Arc::new(dom),
            Err(e) => return self.live(session).map(Some).ok_or(e),
        };
        self.cache.locked().insert(session.to_owned(), (dom.seq(), dom.clone()));
        Ok(Some(dom))
    }

    /// The session, or [`Errc::NotFound`].
    pub(crate) fn get(&self, session: &str) -> Result<Arc<Dom>> {
        self.load(session)?.ok_or_else(|| not_found(session))
    }

    /// Every session that belongs to a project, live ones first, with its DOM. Unreadable ones are logged.
    pub(crate) fn all(&self) -> Result<Vec<(SessionInfo, Arc<Dom>)>> {
        let mut ids: Vec<String> = self.bus.ids().iter().map(|id| id.as_str().to_owned()).collect();
        for listing in self.store.list()? {
            match listing {
                Listing::Session(info) if !ids.contains(&info.id) => ids.push(info.id),
                Listing::Session(_) => {}
                Listing::Unreadable { id, error } => tracing::warn!(session = %id, %error, "skipping an unreadable session journal"),
            }
        }
        let mut out = Vec::new();
        for id in ids {
            match self.load(&id) {
                Ok(dom) => out.extend(dom.and_then(|dom| Some((SessionInfo::from_dom(&dom)?, dom)))),
                Err(error) => tracing::warn!(session = %id, %error, "skipping a session that can't be read"),
            }
        }
        Ok(out)
    }

    /// The sessions of `project`, newest first (ties by id).
    pub(crate) fn project(&self, project: &str) -> Result<Vec<(SessionInfo, Arc<Dom>)>> {
        let mut sessions = self.all()?;
        sessions.retain(|(info, _)| info.project == project);
        sessions.sort_by(|(a, _), (b, _)| b.created.cmp(&a.created).then_with(|| a.id.cmp(&b.id)));
        Ok(sessions)
    }

    /// Session `id` of `project`; [`Errc::NotFound`] when missing or elsewhere.
    pub(crate) fn in_project(&self, project: &str, id: &str) -> Result<Arc<Dom>> {
        let dom = self.get(id)?;
        match session_project(&dom) {
            Some(p) if p == project => Ok(dom),
            _ => Err(not_found(id)),
        }
    }

    pub(crate) fn commit(&self, session: &str, draft: Draft) -> Result<Patch> {
        if let Some(writer) = self.bus.get(session) {
            return writer.commit_at(draft, now_ms());
        }
        let journal = self.store.open(session)?;
        let mut dom = journal.load()?;
        let patch = dom.commit(draft, now_ms())?;
        journal.append_applied(&patch, &dom)?;
        journal.sync()?;
        let seq = journal.last_seq();
        drop(journal);
        self.cache.locked().insert(session.to_owned(), (seq, Arc::new(dom)));
        Ok(patch)
    }
}
