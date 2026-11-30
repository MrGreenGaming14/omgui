//! The journal-backed home of every session on this node: live writers on the bus persisted through their journals.

use super::no_session;
use loa_bus::{Authorize, Bus, Journal, NodeKey, SessionWriter, Store, WriterConfig};
use loa_contracts::harness::Adapter;
use loa_core::{Dom, Draft, ElementKind, NodeId, Op, PatchSink, attr};
use loa_util::LockExt;
use loa_util::error::{Context, Errc, Error, Result};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// One live session: the writer every change goes through and the journal it persists to.
#[derive(Clone)]
pub struct Live {
    pub writer: Arc<SessionWriter>,
    pub journal: Arc<Journal>,
}

/// The sessions under one journal [`Store`], opened as writers on one [`Bus`].
pub struct Library {
    store: Store,
    bus: Arc<Bus>,
    local: NodeKey,
    authorize: Arc<dyn Authorize>,
    journals: Mutex<HashMap<String, Arc<Journal>>>,
}

fn no_turn() -> Error {
    Error::new(Errc::NotFound, "no such turn in the session")
}

impl Library {
    /// `local` owns every session this library creates or opens; peer requests pass `authorize`.
    pub fn new(store: Store, bus: Arc<Bus>, local: NodeKey, authorize: Arc<dyn Authorize>) -> Self {
        Self { store, bus, local, authorize, journals: Mutex::default() }
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn bus(&self) -> &Arc<Bus> {
        &self.bus
    }

    /// Creates an empty session and opens its writer.
    pub fn create(&self, id: &str) -> Result<Live> {
        let journal = self.store.create(id)?;
        self.attach(id, journal, Dom::new())
    }

    /// The live session `id`, opening it from its journal when it isn't live.
    pub fn open(&self, id: &str) -> Result<Live> {
        if let Some(live) = self.live(id) {
            return Ok(live);
        }
        let journal = self.store.open(id)?;
        let dom = journal.load()?;
        self.attach(id, journal, dom)
    }

    /// Forks `source_id`'s journal at `seq` into the live session `new_id`.
    pub fn fork(&self, source_id: &str, seq: u64, new_id: &str) -> Result<Live> {
        let fork = self.journal(source_id)?.fork(seq, new_id)?;
        let dom = fork.load()?;
        self.attach(new_id, fork, dom)
    }

    fn attach(&self, id: &str, journal: Journal, dom: Dom) -> Result<Live> {
        let journal = Arc::new(journal);
        let writer = self.bus.open(WriterConfig {
            session: id.into(),
            owner: self.local,
            local: self.local,
            dom,
            persist: Box::new(Arc::clone(&journal)),
            authorize: Arc::clone(&self.authorize),
        })?;
        self.journals.locked().insert(id.to_owned(), Arc::clone(&journal));
        Ok(Live { writer, journal })
    }

    /// The session if it is live.
    pub fn live(&self, id: &str) -> Option<Live> {
        let journal = self.journals.locked().get(id).cloned()?;
        let writer = self.bus.get(id)?;
        Some(Live { writer, journal })
    }

    /// Closes a live session (writer refuses commits, journal synced and released); returns whether it was live.
    pub fn close(&self, id: &str) -> Result<bool> {
        let journal = self.journals.locked().remove(id);
        let writer = self.bus.close(id);
        if let Some(journal) = &journal {
            journal.close()?;
        }
        Ok(journal.is_some() || writer.is_some())
    }

    /// Closes and deletes a session. Its forks keep working.
    pub fn delete(&self, id: &str) -> Result<()> {
        self.close(id)?;
        self.store.delete(id)
    }

    /// The current DOM of a session, live or not.
    pub fn load(&self, id: &str) -> Result<Dom> {
        match self.live(id) {
            Some(live) => Ok(live.writer.with_dom(Dom::clone)),
            None => self.store.open(id)?.load(),
        }
    }

    /// The live journal of `id`, or its stored one opened for reading.
    fn journal(&self, id: &str) -> Result<Arc<Journal>> {
        match self.live(id) {
            Some(live) => Ok(live.journal),
            None => Ok(Arc::new(self.store.open(id)?)),
        }
    }

    /// The session's DOM right after patch `seq`.
    fn load_at(&self, id: &str, seq: u64) -> Result<Dom> {
        self.journal(id)?.load_at(seq)
    }

    fn each_patch(&self, id: &str, mut f: impl FnMut(&loa_core::Patch)) -> Result<()> {
        for patch in self.journal(id)?.patches(1)? {
            f(&patch?);
        }
        Ok(())
    }

    /// Sequence of the patch that inserted each live `<turn>` directly under the session root, in journal order.
    pub fn turn_seqs(&self, id: &str) -> Result<Vec<(NodeId, u64)>> {
        let dom = self.load(id)?;
        let Some(root) = dom.root().map(|r| r.id) else { return Ok(Vec::new()) };
        let mut out = Vec::new();
        self.each_patch(id, |patch| {
            if let Op::Insert { parent, kind: ElementKind::Turn, .. } = &patch.op
                && *parent == root
                && dom.contains(patch.node)
            {
                out.push((patch.node, patch.seq));
            }
        })?;
        Ok(out)
    }

    /// The DOM right before the turn holding `node` (the turn or anything in it) was inserted.
    pub fn before_turn(&self, id: &str, node: NodeId) -> Result<Dom> {
        let dom = self.load(id)?;
        let turn = std::iter::once(node)
            .chain(dom.ancestors(node).map(|n| n.id))
            .find(|n| dom.get(*n).is_some_and(|n| n.kind == ElementKind::Turn))
            .ok_or_else(no_turn)?;
        let mut seq = None;
        self.each_patch(id, |patch| {
            if seq.is_none() && patch.node == turn && matches!(patch.op, Op::Insert { .. }) {
                seq = Some(patch.seq);
            }
        })?;
        self.load_at(id, seq.ok_or_else(no_turn)? - 1)
    }

    /// The DOM to fork `id` from so that `turn` is the last turn kept.
    pub fn through_turn(&self, id: &str, turn: NodeId) -> Result<Dom> {
        let turns = self.turn_seqs(id)?;
        let at = turns.iter().position(|(node, _)| *node == turn).ok_or_else(no_turn)?;
        match turns.get(at + 1) {
            Some((_, next)) => self.load_at(id, next - 1),
            None => self.load(id),
        }
    }

    /// Reads a native harness session into a new session `id` owned by `node`, keeping its native id.
    pub fn import(&self, adapter: &dyn Adapter, native: &Path, id: &str, node: &str) -> Result<Live> {
        self.import_with(id, node, None, |live| adapter.import(native, live.writer.as_ref()))
    }

    /// Builds an import out of sight and exposes the complete journal in one rename.
    /// `load` gets the staging and final directories; persisted asset paths must use the latter.
    pub fn import_staged(&self, id: &str, node: &str, project: &str, load: impl FnOnce(&Path, &Path, &dyn PatchSink) -> Result<()>) -> Result<()> {
        const STAGE: &str = "Can't stage the imported session";
        let staging = tempfile::Builder::new().prefix(".import-").tempdir_in(self.store.root()).context(STAGE)?;
        let scratch = Self::new(self.store.with_root(staging.path())?, Arc::new(Bus::new()), self.local, self.authorize.clone());
        let target = self.store.root().join(id);
        let staged = staging.path().join(id);
        scratch.import_with(id, node, Some(project), |live| load(&staged, &target, live.writer.as_ref()))?;
        scratch.close(id)?;
        std::fs::rename(&staged, &target).context(STAGE)
    }

    fn import_with(&self, id: &str, node: &str, project: Option<&str>, load: impl FnOnce(&Live) -> Result<()>) -> Result<Live> {
        let live = self.create(id)?;
        let imported = load(&live).and_then(|()| {
            let writer = &live.writer;
            let root = writer.with_dom(|dom| dom.root().cloned()).ok_or_else(no_session)?;
            if let Some(native_id) = root.str_attr(attr::ID).filter(|n| *n != id) {
                if root.attr(attr::NATIVE_ID).is_none() {
                    writer.commit(Draft::set(root.id, attr::NATIVE_ID, native_id))?;
                }
                writer.commit(Draft::set(root.id, attr::ID, id))?;
            }
            if root.str_attr(attr::NODE) != Some(node) {
                writer.commit(Draft::set(root.id, attr::NODE, node))?;
            }
            if let Some(project) = project {
                writer.commit(Draft::set(root.id, attr::PROJECT, project))?;
            }
            live.journal.sync()
        });
        if let Err(error) = imported {
            // Leave no half imported session behind.
            let _ = self.delete(id);
            return Err(error);
        }
        Ok(live)
    }

    /// Writes session `id` as a native session of `adapter`'s harness.
    pub fn export(&self, adapter: &dyn Adapter, id: &str, out: &Path) -> Result<()> {
        adapter.export(&self.load(id)?, out)
    }

    /// Writes session `id` as debugging XML.
    pub fn export_xml(&self, id: &str, out: &Path) -> Result<()> {
        std::fs::write(out, loa_core::xml::to_string(&self.load(id)?)).with_context(|| out.display().to_string())
    }
}
