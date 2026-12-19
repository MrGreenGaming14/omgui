use omgui_bus::{Listing, SessionWriter};
use omgui_contracts_harness::session::{title, turn_prompt};
use omgui_core_api::{Dom, ElementKind, attr};
use omgui_core_api::NodeId;
use omgui_session::library::Library;
use omgui_trust::SessionFacts;
use omgui_util_api::LockExt;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub(crate) fn session_facts(dom: &Dom) -> Option<SessionFacts> {
    let root = dom.root()?;
    let project = root.str_attr(attr::PROJECT).map(str::to_owned);
    Some(SessionFacts { id: root.str_attr(attr::ID)?.to_owned(), created_ms: root.int_attr(attr::CREATED)?, project })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalTurn {
    pub id: NodeId,
    pub preview: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalSession {
    pub facts: SessionFacts,
    pub title: String,
    pub harness: String,
    pub last_seq: u64,
    pub turns: Vec<LocalTurn>,
}

impl LocalSession {
    pub fn from_dom(dom: &Dom) -> Option<Self> {
        let facts = session_facts(dom)?;
        let root = dom.root()?;
        let turns = dom
            .children_of_kind(root.id, ElementKind::Turn)
            .map(|turn| LocalTurn { id: turn.id, preview: turn_prompt(dom, turn.id).unwrap_or_default() })
            .collect();
        Some(Self {
            title: title(dom).unwrap_or_default(),
            harness: root.str_attr(attr::HARNESS).unwrap_or_default().to_owned(),
            last_seq: dom.seq(),
            facts,
            turns,
        })
    }

    pub fn label(&self) -> String {
        if self.title.is_empty() { self.facts.id.clone() } else { self.title.clone() }
    }
}

pub(crate) struct Sessions {
    pub library: Arc<Library>,
    cache: Mutex<HashMap<String, LocalSession>>,
}

impl Sessions {
    pub fn new(library: Arc<Library>) -> Self { Self { library, cache: Mutex::default() } }

    pub fn list(&self) -> Vec<LocalSession> {
        let Ok(listings) = self.library.store().list() else { return Vec::new() };
        let mut out: Vec<LocalSession> = listings
            .into_iter()
            .filter_map(|listing| match listing {
                Listing::Session(info) => Some(info),
                Listing::Unreadable { .. } => None,
            })
            .filter_map(|info| match self.library.live(&info.id) {
                Some(live) => live.writer.is_writer().then(|| live.writer.with_dom(LocalSession::from_dom)).flatten(),
                None => self.closed(&info.id, info.last_seq),
            })
            .collect();
        out.sort_by(|a, b| b.facts.created_ms.cmp(&a.facts.created_ms).then_with(|| a.facts.id.cmp(&b.facts.id)));
        out
    }

    fn closed(&self, id: &str, seq: u64) -> Option<LocalSession> {
        let mut cache = self.cache.locked();
        if let Some(session) = cache.get(id).filter(|s| s.last_seq == seq) {
            return Some(session.clone());
        }
        let session = LocalSession::from_dom(&*self.library.load(id).ok()?)?;
        cache.insert(id.to_owned(), session.clone());
        Some(session)
    }

    pub fn writer(&self, id: &str) -> Option<Arc<SessionWriter>> {
        let live = self.library.open(id).ok()?;
        live.writer.is_writer().then_some(live.writer)
    }
}
