use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, MutexGuard, Weak};

use omgui_bus::{JournalFingerprint, SessionLineage, SessionWriter, Store};
use omgui_contracts_base::session::SessionSummary;
use omgui_contracts_harness::{Answer, Prompt, SessionConfig};
use omgui_core::{Dom, ElementKind, NodeId, SessionMode, attr};
use omgui_util::LockExt;
use omgui_util::error::Result;
use serde::{Deserialize, Serialize};

use crate::Application;

/// Journal publications refer to a revision of the canonical local snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AppEvent {
    Bound { session: String },
    Unbound { session: String },
    Journal { session: String, seq: u64 },
    Closed { session: String },
    Problem { session: String, message: String },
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

impl SessionRow {
    fn of(dom: &Dom) -> Option<Self> {
        let SessionSummary { id, title, project, node, waiting, updated } = SessionSummary::from_dom(dom)?;
        let root = dom.root()?;
        let harness = root.str_attr(attr::HARNESS).map(str::to_owned);
        let delegated = root.attr(attr::DELEGATED_ACCESS).is_some();
        Some(Self { id, title, project, delegated, harness, node, waiting, working: false, bound: false, updated, seq: dom.seq() })
    }
}

/// Catalog queries cache small projections separately from the DOMs used by transcripts.
#[derive(Default)]
pub(super) struct SessionCatalog {
    pub(super) entries: HashMap<String, CatalogEntry>,
}

#[derive(Default)]
pub(super) struct CatalogEntry {
    revision: Option<Revision>,
    pub(super) lineage: Option<SessionLineage>,
    // Outer None means only lineage is known; inner None means no session root.
    row: Option<Option<SessionRow>>,
    busy: bool,
    pub(super) tree: Option<crate::session_activity::TreeDetails>,
}

enum Revision {
    Disk(JournalFingerprint),
    Live(Weak<SessionWriter>, u64),
}

impl CatalogEntry {
    fn at(&mut self, revision: Revision) -> &mut Self {
        let matching = match (&self.revision, &revision) {
            (Some(Revision::Disk(old)), Revision::Disk(new)) => old == new,
            (Some(Revision::Live(old, a)), Revision::Live(new, b)) => a == b && Weak::ptr_eq(old, new),
            _ => false,
        };
        if !matching {
            *self = Self { revision: Some(revision), ..Self::default() };
        }
        self
    }

    fn refresh_disk(&mut self, id: &str, fingerprint: JournalFingerprint, store: &Store, rows: bool) {
        let entry = self.at(Revision::Disk(fingerprint));
        let refreshed = if rows && entry.row.is_none() {
            store.read_with_lineage(id).map(|(dom, lineage)| {
                entry.lineage = Some(lineage);
                entry.row = Some(SessionRow::of(&dom));
            })
        } else if entry.lineage.is_none() {
            store.session_lineage(id).map(|lineage| entry.lineage = Some(lineage))
        } else {
            Ok(())
        };
        if let Err(error) = refreshed {
            tracing::warn!(session = %id, %error, "skipping an unreadable session journal");
        }
    }
}

/// Transportable commands use ordinary app defaults. Rust integrations needing
/// model selectors, attachments or custom host tools can use the typed methods.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum Command {
    Start { id: String, harness: String, cwd: PathBuf, project: Option<String>, mode: Option<SessionMode> },
    Resume { id: String },
    Send { id: String, text: String },
    Interrupt { id: String },
    Answer { id: String, decision: NodeId, values: Vec<String>, reason: Option<String> },
    Close { id: String, #[serde(default)] delete: bool },
    Shutdown,
}

impl Application {
    pub async fn execute(&self, command: Command) -> Result<()> {
        match command {
            Command::Start { id, harness, cwd, project, mode } => self.start(&harness, SessionConfig { session_id: id, cwd, project, mode, ..SessionConfig::default() }).await.map(drop),
            Command::Resume { id } => self.resume(&id, SessionConfig::default()).await.map(drop),
            Command::Send { id, text } => self.send(&id, Prompt { text, ..Prompt::default() }).await,
            Command::Interrupt { id } => self.interrupt(&id).await,
            Command::Answer { id, decision, values, reason } => self.answer(&id, decision, Answer { values, reason, by: String::new() }).await,
            Command::Close { id, delete } => self.close(&id, delete).await,
            Command::Shutdown => self.shutdown().await,
        }
    }

    pub fn list(&self) -> Result<Vec<SessionRow>> {
        let catalog = self.session_catalog(true)?;
        let bound: HashSet<_> = self.bindings().into_iter().collect();
        let mut sessions = Vec::with_capacity(catalog.entries.len());
        for (id, entry) in &catalog.entries {
            if let Some(mut row) = entry.row.clone().flatten() {
                row.bound = bound.contains(id);
                row.working = row.bound && entry.busy;
                sessions.push(row);
            }
        }
        drop(catalog);
        sessions.sort_unstable_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.id.cmp(&b.id)));
        Ok(sessions)
    }

    pub(super) fn session_catalog(&self, rows: bool) -> Result<MutexGuard<'_, SessionCatalog>> {
        // Serialize refreshes so simultaneous list and tree calls share the work.
        let mut catalog = self.0.session_catalog.locked();
        let store = self.library().store();
        let mut disk = Store::fingerprints(store.root())?;
        let live = self.library().live_sessions();
        catalog.entries.retain(|id, _| disk.contains_key(id) || live.iter().any(|(key, _)| key == id));

        for (id, live) in live {
            disk.remove(&id);
            live.writer.with_dom_and_projection_revision(|dom, projection_revision| {
                let revision = Revision::Live(Arc::downgrade(&live.writer), projection_revision);
                let entry = catalog.entries.entry(id).or_default().at(revision);
                entry.lineage.get_or_insert_with(|| live.journal.parent().cloned()
                    .map_or_else(|| SessionLineage::from_dom(dom), SessionLineage::from));
                if rows && entry.row.is_none() {
                    entry.row = Some(SessionRow::of(dom));
                    entry.busy = crate::delegation::sessions::dom_busy(dom);
                }
                // The cached fields may be unchanged; callers still observe
                // the canonical journal sequence, including progress edits.
                if let Some(Some(row)) = &mut entry.row { row.seq = dom.seq(); }
            });
        }
        for (id, fingerprint) in disk {
            if let Some(entry) = catalog.entries.get_mut(&id) {
                entry.refresh_disk(&id, fingerprint, store, rows);
            } else {
                let mut entry = CatalogEntry::default();
                entry.refresh_disk(&id, fingerprint, store, rows);
                catalog.entries.insert(id, entry);
            }
        }
        Ok(catalog)
    }
}

/// Empty abandoned launches aren't history; a recovery marker or lineage still is.
pub fn keeps_history(dom: &Dom) -> bool {
    dom.root().is_some_and(|root| dom.children_of_kind(root.id, ElementKind::Turn).next().is_some() || root.attr(attr::PARENT_SESSION).is_some())
        || omgui_session::rewind::has_recovery_state(dom)
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_bus::NodeKey;
    use omgui_core::{Draft, PatchSink, Value};

    fn live_catalog() -> (tempfile::TempDir, Application, Arc<SessionWriter>, NodeId, NodeId) {
        let temp = tempfile::tempdir().unwrap();
        let app = Application::open_local(temp.path().into(), NodeKey([1; 32]), "local".into()).unwrap();
        let writer = app.library().create("s").unwrap().writer;
        let root = writer.commit(Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
            (attr::ID, Value::from("s")), (attr::HARNESS, "omp".into()),
            (attr::NODE, "local".into()), (attr::CREATED, 100_i64.into()),
        ], "")).unwrap().node;
        let job = writer.commit(Draft::insert(root, ElementKind::Job, [(attr::KIND, "subagent")], "")).unwrap().node;
        (temp, app, writer, root, job)
    }

    #[test]
    fn live_catalog_preserves_rows_and_revisions_across_progress_batches() {
        let (_temp, app, writer, root, job) = live_catalog();
        let before = app.list().unwrap().remove(0);
        writer.commit_batch_if_revision(before.seq, [
            Draft::set(job, attr::CONTEXT_TOKENS, 42_i64),
            Draft::set(job, attr::CONTEXT_WINDOW, 100_i64),
        ]).unwrap();
        let after_progress = app.list().unwrap().remove(0);
        assert_eq!(after_progress, SessionRow { seq: before.seq + 2, ..before });
        let catalog = app.session_catalog(false).unwrap();
        assert!(matches!(catalog.entries["s"].revision.as_ref(), Some(Revision::Live(_, rev)) if *rev == before.seq));
        drop(catalog);

        writer.commit_batch_if_revision(after_progress.seq, [
            Draft::set(root, attr::TITLE, "Renamed"),
            Draft::insert(root, ElementKind::Decision, [(attr::KIND, "approval"), (attr::STATUS, "waiting")], ""),
            Draft::set(job, attr::ENDED, 500_i64),
            // A progress edit at the tail must not mask the earlier invalidation.
            Draft::set(job, attr::CONTEXT_TOKENS, 60_i64),
        ]).unwrap();
        let changed = app.list().unwrap().remove(0);
        assert_eq!((changed.title.as_str(), changed.waiting, changed.updated, changed.seq),
            ("Renamed", true, after_progress.updated, after_progress.seq + 4));
        writer.commit(Draft::clear(root, attr::TITLE)).unwrap();
        let turn = writer.commit_at(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, "running")], ""), 510).unwrap().node;
        let message = writer.commit_at(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, "user")], ""), 520).unwrap().node;
        let first = app.list().unwrap().remove(0);
        assert_eq!((first.title.as_str(), first.updated), ("New session", 520));
        writer.commit_at(Draft::append(message, "A streamed title"), 530).unwrap();
        let streamed = app.list().unwrap().remove(0);
        assert_eq!((streamed.title.as_str(), streamed.updated), ("A streamed title", 520));

        writer.commit_at(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, "user")], "Follow up"), 540).unwrap();
        let progress = writer.commit_at(Draft::set(job, attr::CONTEXT_TOKENS, 70_i64), 550).unwrap();
        let follow_up = app.list().unwrap().remove(0);
        assert_eq!(follow_up, SessionRow { updated: 540, seq: progress.seq, ..streamed });

        app.library().close("s").unwrap();
        assert_eq!(app.list().unwrap()[0], follow_up);
        let reopened = app.library().open("s").unwrap();
        assert_eq!(app.list().unwrap()[0], follow_up);
        reopened.writer.commit_batch_if_revision(follow_up.seq, [
            Draft::set(turn, attr::STATUS, "done"),
            Draft::set(turn, attr::ENDED, 560_i64),
            Draft::set(job, attr::CONTEXT_TOKENS, 80_i64),
        ]).unwrap();
        assert_eq!(app.list().unwrap()[0], SessionRow { updated: 560, seq: follow_up.seq + 3, ..follow_up });
    }

    #[test]
    #[ignore = "manual session catalog measurement, no timing assertion"]
    fn measure_live_catalog_progress() {
        use std::hint::black_box;
        use std::time::{Duration, Instant};

        for nodes in [64, 4096] {
            let (_temp, app, writer, root, job) = live_catalog();
            writer.commit_batch_if_revision(writer.seq(), (0..nodes).map(|_|
                Draft::insert(root, ElementKind::Message, [(attr::ROLE, "assistant")], "Sample history"))).unwrap();
            black_box(app.list().unwrap());
            for attribute in [attr::CONTEXT_TOKENS, attr::TITLE] {
                let mut elapsed = Duration::ZERO;
                for tick in 0..256_i64 {
                    let edit = if attribute == attr::CONTEXT_TOKENS {
                        Draft::set(job, attribute, tick)
                    } else {
                        Draft::set(root, attribute, format!("Title {tick}"))
                    };
                    writer.commit(edit).unwrap();
                    let start = Instant::now();
                    black_box(app.list().unwrap());
                    elapsed += start.elapsed();
                }
                eprintln!("{nodes} messages, {attribute}: {:?}/list", elapsed / 256);
            }
        }
    }
}
