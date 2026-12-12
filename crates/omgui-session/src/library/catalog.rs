use super::Library;
use omgui_bus::{JournalFingerprint, SessionWriter, Store};
use omgui_core::{Dom, ElementKind, NodeId, attr};
use omgui_util::LockExt;
use omgui_util::error::Result;
use std::collections::HashMap;
use std::sync::{Arc, Weak};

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

enum Revision {
    Disk(JournalFingerprint),
    Live(Weak<SessionWriter>, u64),
}

#[derive(Default)]
pub(super) struct Catalog {
    entries: HashMap<String, (Revision, Metadata)>,
}

impl Library {
    // Serialize scans, but never hold the live registry across disk reads. Visit live
    // writers first (including closing ones), then saved journals in Store::list order.
    fn visit_catalog(&self, mut visit: impl FnMut(&str, &Metadata)) -> Result<()> {
        let mut catalog = self.catalog.locked();
        let mut disk = Store::fingerprints(self.store.root())?;
        let mut live = self.live_sessions();
        live.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        catalog.entries.retain(|id, _| disk.contains_key(id));
        for (id, live) in live {
            disk.remove(&id);
            live.writer.with_dom_and_projection_revision(|dom, revision| {
                let writer = Arc::downgrade(&live.writer);
                if let Some((Revision::Live(old, at), metadata)) = catalog.entries.get(&id)
                    && *at == revision && Weak::ptr_eq(old, &writer)
                {
                    return visit(&id, metadata);
                }
                let metadata = Metadata::of(&id, dom);
                visit(&id, &metadata);
                catalog.entries.insert(id, (Revision::Live(writer, revision), metadata));
            });
        }
        let mut disk: Vec<_> = disk.into_iter().collect();
        disk.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        for (id, fingerprint) in disk {
            if let Some((Revision::Disk(old), metadata)) = catalog.entries.get(&id)
                && *old == fingerprint
            {
                visit(&id, metadata);
                continue;
            }
            // Validate lineage as list does, without a separate recovery pass or
            // evicting selected transcripts from the bounded snapshot cache.
            match self.store.read_with_lineage(&id) {
                Ok((dom, _)) => {
                    let metadata = Metadata::of(&id, &dom);
                    visit(&id, &metadata);
                    catalog.entries.insert(id, (Revision::Disk(fingerprint), metadata));
                }
                Err(error) => {
                    catalog.entries.remove(&id);
                    tracing::warn!(session = %id, %error, "skipping an unreadable session journal");
                }
            }
        }
        Ok(())
    }

    pub fn project_members(&self, project: Option<&str>) -> Result<Vec<Arc<ProjectMember>>> {
        let mut members = Vec::new();
        self.visit_catalog(|_, metadata| {
            if let Some(member) = &metadata.member && project.is_none_or(|p| member.project.trim() == p) {
                members.push(Arc::clone(member));
            }
        })?;
        Ok(members)
    }

    pub fn native_sessions(&self, harness: &str) -> Result<HashMap<String, String>> {
        let mut imported = HashMap::new();
        self.visit_catalog(|id, metadata| {
            if let Some((source, native)) = &metadata.native && source == harness {
                imported.entry(native.clone()).or_insert_with(|| id.to_owned());
            }
        })?;
        Ok(imported)
    }
}
