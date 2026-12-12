use super::Library;
use omgui_bus::{Journal, JournalFingerprint, SessionId, SessionLineage, SessionWriter, Store};
use omgui_contracts_base::session::{SessionSummary, TitleSource};
use omgui_contracts_base::session_tree::TreeTurn;
use serde::{Deserialize, Serialize};
use omgui_core::{Dom, ElementKind, NodeId, attr};
use omgui_util::LockExt;
use omgui_util::error::Result;
use std::collections::HashMap;
use std::sync::{Arc, MutexGuard, Weak};

pub struct ProjectMember {
    pub id: String,
    pub root: NodeId,
    // Preserve the stored spelling for rename rollback.
    pub project: String,
    pub cwd: Option<String>,
    pub created: i64,
    pub last_active: i64,
}

impl ProjectMember {
    pub fn from_dom(dom: &Dom) -> Option<Self> {
        let root = dom.root()?;
        let project = root.str_attr(attr::PROJECT).filter(|p| !p.trim().is_empty())?;
        let id = root.str_attr(attr::ID)?;
        let created = root.int_attr(attr::CREATED).unwrap_or(0);
        let turns = dom.children_of_kind(root.id, ElementKind::Turn);
        let last_active = turns.flat_map(|t| [t.int_attr(attr::STARTED), t.int_attr(attr::ENDED)]).flatten().fold(created, i64::max);
        let cwd = root.str_attr(attr::CWD).map(str::to_owned);
        Some(Self { id: id.to_owned(), root: root.id, project: project.to_owned(), cwd, created, last_active })
    }
}

struct Metadata {
    member: Option<Arc<ProjectMember>>,
    native: Option<(String, String)>,
}

impl Metadata {
    fn selected(&self, project: Option<&str>) -> bool {
        project.is_some_and(|p| self.member.as_ref().is_some_and(|m| m.project.trim() == p))
    }

    fn of(id: &str, dom: &Dom) -> Self {
        // A copied journal under a different directory is not another session.
        let Some(root) = dom.root().filter(|root| root.str_attr(attr::ID) == Some(id)) else {
            return Self { member: None, native: None };
        };
        let native = root.str_attr(attr::HARNESS).zip(root.str_attr(attr::NATIVE_ID));
        Self {
            member: ProjectMember::from_dom(dom).map(Arc::new),
            native: native.map(|(harness, id)| (harness.to_owned(), id.to_owned())),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRow {
    pub id: String,
    pub title: String,
    pub project: Option<String>,
    #[serde(default)]
    pub delegated: bool,
    pub harness: Option<String>,
    pub node: String,
    pub waiting: bool,
    pub working: bool,
    pub bound: bool,
    pub updated: i64,
    pub seq: u64,
}

#[derive(Default)]
pub struct CatalogEntry {
    pub lineage: Option<SessionLineage>,
    // Outer None means only lineage is known; inner None means no session root.
    pub row: Option<Option<SessionRow>>,
    pub turns: Option<Vec<TreeTurn>>,
    title: TitleSource,
    metadata: Option<Metadata>,
}

impl CatalogEntry {
    pub fn project_snapshot(&mut self, id: &str, dom: &Dom) {
        self.project_row(dom);
        self.metadata = Some(Metadata::of(id, dom));
    }

    fn project_row(&mut self, dom: &Dom) {
        self.row = Some(SessionSummary::project(dom).map(|(summary, source)| {
            self.title = source;
            let SessionSummary { id, title, project, node, waiting, updated } = summary;
            let root = dom.root().expect("a session summary has a root");
            let harness = root.str_attr(attr::HARNESS).map(str::to_owned);
            let delegated = root.attr(attr::DELEGATED_ACCESS).is_some();
            SessionRow { id, title, project, delegated, harness, node, waiting, working: false, bound: false, updated, seq: dom.seq() }
        }));
    }

    // Reconstruct cold histories once for both consumers. Recheck membership
    // on a selected snapshot miss: replacement can race enumeration.
    fn load(&mut self, library: &Library, id: &str, at: JournalFingerprint, project: Option<&str>) -> Result<Option<Arc<Dom>>> {
        if let Some(meta) = &self.metadata {
            if !meta.selected(project) { return Ok(None); }
            if let Some(dom) = library.cached(id, at) { return Ok(Some(dom)); }
        }
        let (dom, lineage) = library.store.read_with_lineage(id)?;
        self.lineage = Some(lineage);
        self.project_snapshot(id, &dom);
        Ok(self.metadata.as_ref().is_some_and(|meta| meta.selected(project)).then(|| library.cache_saved(id, at, dom)))
    }
}

#[derive(Default)]
pub struct Catalog {
    live: HashMap<SessionId, (Weak<SessionWriter>, u64, CatalogEntry)>,
    saved: Vec<(String, Option<JournalFingerprint>, CatalogEntry)>,
}

enum CatalogSource<'a> {
    Live(&'a Dom, &'a Journal),
    Saved(JournalFingerprint),
}

impl Catalog {
    pub fn iter(&self) -> impl Iterator<Item = (&str, &CatalogEntry)> {
        self.live.iter().map(|(id, (_, _, value))| (id.as_str(), value))
            .chain(self.saved.iter().map(|(id, _, value)| (id.as_str(), value)))
    }

    pub fn entry(&mut self, id: &str) -> &mut CatalogEntry {
        if let Some((_, _, value)) = self.live.get_mut(id) { return value; }
        let i = self.saved.binary_search_by(|(key, ..)| key.as_str().cmp(id)).unwrap_or_else(|i| {
            // A requested session can appear between enumeration and direct
            // load. Its unstamped projection cannot survive the next refresh.
            self.saved.insert(i, (id.to_owned(), None, CatalogEntry::default()));
            i
        });
        &mut self.saved[i].2
    }

    /// Present live writers first (including closing ones), then saved
    /// journals in ID order. Live callbacks run under the writer lock.
    fn refresh(&mut self, library: &Library, mut visit: impl FnMut(&str, &mut CatalogEntry, CatalogSource<'_>) -> Result<()>) -> Result<()> {
        let mut refresh = |id: &str, entry: &mut CatalogEntry, source: CatalogSource<'_>| {
            if let Err(error) = visit(id, entry, source) {
                *entry = CatalogEntry::default();
                tracing::warn!(session = %id, %error, "skipping an unreadable session journal");
            }
        };
        let mut disk = Store::fingerprints(library.store.root())?;
        let writers: Vec<_> = {
            let live = library.live.locked();
            self.live.retain(|id, _| live.contains_key(id));
            live.values().map(|e| (Arc::clone(&e.live.writer), Arc::clone(&e.live.journal))).collect()
        };
        for (writer, journal) in writers {
            let id = writer.session().as_str();
            disk.remove(id);
            writer.with_dom_and_projection_revision(|dom, revision| {
                let fresh = || (Arc::downgrade(&writer), revision, CatalogEntry::default());
                let entry = self.live.entry(writer.session().clone()).or_insert_with(fresh);
                if entry.1 != revision || entry.0.as_ptr() != Arc::as_ptr(&writer) { *entry = fresh(); }
                refresh(id, &mut entry.2, CatalogSource::Live(dom, &journal));
            });
        }
        // Keep saved IDs in order across scans; only additions require sorting.
        let saved = &mut self.saved;
        saved.retain_mut(|(id, at, value)| {
            let Some(current) = disk.remove(id) else { return false };
            if *at != Some(current) { *at = Some(current); *value = CatalogEntry::default(); }
            true
        });
        if !disk.is_empty() {
            saved.extend(disk.into_iter().map(|(id, at)| (id, Some(at), CatalogEntry::default())));
            saved.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        }
        for (id, at, value) in saved {
            refresh(id, value, CatalogSource::Saved(at.expect("refreshed journal")));
        }
        Ok(())
    }
}

impl Library {
    pub fn session_catalog(&self, rows: bool) -> Result<MutexGuard<'_, Catalog>> {
        let mut catalog = self.catalog.locked();
        catalog.refresh(self, |id, entry, source| {
            match source {
                CatalogSource::Saved(at) if rows => { entry.load(self, id, at, None)?; }
                CatalogSource::Saved(_) if entry.lineage.is_none() => entry.lineage = Some(self.store.session_lineage(id)?),
                CatalogSource::Saved(_) => {}
                CatalogSource::Live(dom, journal) => {
                    entry.lineage.get_or_insert_with(|| journal.parent().cloned()
                        .map_or_else(|| SessionLineage::from_dom(dom), SessionLineage::from));
                    if rows && entry.row.is_none() { entry.project_row(dom); }
                    if let Some(Some(row)) = &mut entry.row {
                        if row.seq != dom.seq() {
                            entry.title.refresh(dom, &mut row.title);
                            row.seq = dom.seq();
                        }
                        row.working = dom.has_open_turn() || dom.has_running_shell();
                    }
                }
            }
            Ok(())
        })?;
        Ok(catalog)
    }

    fn visit_catalog(&self, project: Option<&str>, mut visit: impl FnMut(&str, &Metadata, Option<&Dom>)) -> Result<()> {
        self.catalog.locked().refresh(self, |id, entry, source| {
            match source {
                CatalogSource::Live(dom, _) => {
                    let meta = entry.metadata.get_or_insert_with(|| Metadata::of(id, dom));
                    visit(id, meta, meta.selected(project).then_some(dom));
                }
                CatalogSource::Saved(at) => {
                    let snapshot = entry.load(self, id, at, project)?;
                    if let Some(meta) = &entry.metadata { visit(id, meta, snapshot.as_deref()); }
                }
            }
            Ok(())
        })
    }

    pub fn project_members(&self, project: Option<&str>) -> Result<Vec<Arc<ProjectMember>>> {
        let mut members = Vec::new();
        self.visit_catalog(None, |_, metadata, _| {
            if let Some(member) = &metadata.member && project.is_none_or(|p| member.project.trim() == p) {
                members.push(Arc::clone(member));
            }
        })?;
        Ok(members)
    }

    /// Extract small projections from the same revision as membership. For
    /// live sessions the writer is locked: don't block or reenter the library.
    pub fn visit_project(&self, project: &str, mut visit: impl FnMut(&Arc<ProjectMember>, &Dom)) -> Result<()> {
        self.visit_catalog(Some(project), |_, meta, dom| {
            if let (Some(member), Some(dom)) = (&meta.member, dom) { visit(member, dom); }
        })
    }

    pub fn native_sessions(&self, harness: &str) -> Result<HashMap<String, String>> {
        let mut imported = HashMap::new();
        self.visit_catalog(None, |id, metadata, _| {
            if let Some((source, native)) = &metadata.native && source == harness {
                imported.entry(native.clone()).or_insert_with(|| id.to_owned());
            }
        })?;
        Ok(imported)
    }
}
