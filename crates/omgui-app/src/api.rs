use std::collections::HashSet;
use std::path::PathBuf;

pub use omgui_session::library::SessionRow;
use omgui_contracts_harness::{Answer, Prompt, SessionConfig};
use omgui_core::{Dom, ElementKind, NodeId, SessionMode, attr};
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
        let catalog = self.library().session_catalog(true)?;
        let bound: HashSet<_> = self.bindings().into_iter().collect();
        let entries = catalog.iter();
        let mut rows = Vec::with_capacity(entries.size_hint().0);
        for (id, entry) in entries {
            if let Some(Some(mut row)) = entry.row.clone() {
                row.bound = bound.contains(id);
                row.working &= row.bound;
                rows.push(row);
            }
        }
        drop(catalog);
        rows.sort_unstable_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.id.cmp(&b.id)));
        Ok(rows)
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
    use std::sync::Arc;
    use omgui_bus::{NodeKey, SessionWriter};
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
    fn saved_catalog_keeps_project_and_chat_clocks_distinct_in_either_read_order() {
        for list_first in [false, true] {
            let (_temp, app, writer, root, _) = live_catalog();
            writer.commit(Draft::set(root, attr::PROJECT, " chosen ")).unwrap();
            writer.commit(Draft::set(root, attr::NATIVE_ID, "native")).unwrap();
            let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STARTED, 200_i64)], "")).unwrap().node;
            writer.commit_at(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, "user")], "First"), 300).unwrap();
            app.library().close("s").unwrap();
            if list_first { assert_eq!(app.list().unwrap()[0].updated, 300); }
            let members = app.library().project_members(Some("chosen")).unwrap();
            assert_eq!((members[0].last_active, members[0].project.as_str()), (200, " chosen "));
            assert_eq!(app.library().native_sessions("omp").unwrap()["native"], "s");
            let row = app.list().unwrap().remove(0);
            assert_eq!((row.updated, row.title.as_str()), (300, "First"));
            let live = app.library().open("s").unwrap();
            live.writer.commit(Draft::clear(root, attr::PROJECT)).unwrap();
            live.writer.commit(Draft::set(root, attr::NATIVE_ID, "next")).unwrap();
            assert!(app.library().project_members(None).unwrap().is_empty());
            assert_eq!(app.list().unwrap()[0].project, None);
            app.library().close("s").unwrap();
            let native = app.library().native_sessions("omp").unwrap();
            assert!(!native.contains_key("native"));
            assert_eq!(native["next"], "s");
        }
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
        assert_eq!(writer.with_dom_and_projection_revision(|_, revision| revision), before.seq);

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
    fn live_tree_and_list_share_renames_and_restore_the_first_prompt() {
        let (_temp, app, writer, root, job) = live_catalog();
        let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, "running")], "")).unwrap().node;
        let user = |text: &str| Draft::insert(turn, ElementKind::Message, [(attr::ROLE, "user")], text);
        let first = writer.commit(user("First prompt")).unwrap().node;
        writer.commit(user("Follow-up")).unwrap();
        writer.commit(Draft::set(root, attr::TITLE, "Original")).unwrap();
        let tree_title = || app.session_tree("s", str::to_owned).unwrap().rows.remove(0).label;
        assert_eq!(tree_title(), "Original");
        let before = app.list().unwrap().remove(0);
        writer.commit_batch_if_revision(before.seq, [
            Draft::set(root, attr::TITLE, "  Renamed  "),
            Draft::set(job, attr::CONTEXT_TOKENS, 41_i64),
        ]).unwrap();
        assert_eq!(tree_title(), "Renamed");
        assert_eq!(app.list().unwrap().remove(0), SessionRow { title: "Renamed".into(), seq: before.seq + 2, ..before });

        writer.commit(Draft::set(root, attr::TITLE, "  ")).unwrap();
        assert_eq!(app.list().unwrap()[0].title, "First prompt");
        assert_eq!(tree_title(), "First prompt");
        writer.commit_batch_if_revision(writer.seq(), [
            Draft::set_text(first, "Edited while named"),
            Draft::set(root, attr::TITLE, "Explicit"),
        ]).unwrap();
        assert_eq!(tree_title(), "Explicit");
        let seq = writer.seq();
        assert!(writer.commit_batch_if_revision(seq, [
            Draft::clear(root, attr::TITLE),
            Draft::insert(root, ElementKind::Decision, [(attr::KIND, "question"), (attr::STATUS, "waiting")], ""),
            Draft::insert(root, ElementKind::Job, [(attr::KIND, "shell"), (attr::STATUS, "running")], ""),
            Draft::clear(root, attr::ID),
        ]).is_err());
        writer.with_dom(|dom| {
            assert!(!dom.has_running_shell());
            assert_eq!(dom.waiting_decisions().count(), 0);
        });
        assert_eq!(tree_title(), "Explicit");
        assert_eq!(app.list().unwrap()[0].seq, seq);
        writer.commit(Draft::clear(root, attr::TITLE)).unwrap();
        assert_eq!(tree_title(), "Edited while named");
        assert_eq!(app.list().unwrap()[0].title, "Edited while named");
        app.library().close("s").unwrap();
        assert_eq!(tree_title(), "Edited while named");
        let live = app.library().open("s").unwrap();
        live.writer.commit(Draft::set(root, attr::TITLE, "After reopen")).unwrap();
        assert_eq!(app.list().unwrap()[0].title, "After reopen");
        assert_eq!(tree_title(), "After reopen");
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
