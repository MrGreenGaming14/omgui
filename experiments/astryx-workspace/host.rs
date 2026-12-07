use base64::{Engine, engine::general_purpose::STANDARD};
use omgui_contracts::harness::{Answer, Attachment, BtwRecord, DraftAttachments, HarnessSession, Prompt, SessionEvent, SessionState};
use omgui_core::{ElementKind, NodeId, attr};
use omgui_harness::testing::WatchSink;
use omgui_util::error::{Errc, Error, Result, fail};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, io::Write, path::Path, sync::Arc};
use tempfile::NamedTempFile;
use tokio::sync::mpsc::UnboundedReceiver;

const MAX_PNG: usize = 1024 * 1024;
const MAX_TEXT: usize = 16 * 1024;

pub(super) struct Session {
    pub id: &'static str,
    pub title: &'static str,
    pub harness: Box<dyn HarnessSession>,
    pub journal: Arc<WatchSink>,
    pub events: UnboundedReceiver<SessionEvent>,
    pub side: BTreeMap<String, BtwRecord>,
    pub attachment: Option<(String, NamedTempFile)>,
}

impl Session {
    pub fn apply_event(&mut self, event: SessionEvent) {
        match event {
            SessionEvent::BtwRecord(record) => { self.side.insert(record.id.clone(), record); }
            SessionEvent::BtwDelta { record_id, delta } => {
                if let Some(record) = self.side.get_mut(&record_id) { record.answer.push_str(&delta); }
            }
            _ => {}
        }
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct Intent {
    session: String,
    epoch: u64,
    #[serde(flatten)]
    action: Action,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Action {
    Switch { target: String },
    Attach { name: String, data: String },
    RemoveAttachment,
    Prompt { text: String },
    Answer { decision: NodeId, allow: bool },
    SideQuestion { question: String },
}

pub(super) struct Host<'a> {
    pub sessions: [Session; 2],
    pub active: usize,
    pub epoch: u64,
    pub mode: &'static str,
    pub workspace: &'a Path,
}

impl Host<'_> {
    pub fn snapshot(&self) -> Value {
        let session = &self.sessions[self.active];
        let rows = session.journal.inner.with_dom(|dom| {
            dom.root().into_iter().flat_map(|root| dom.descendants(root.id)).filter_map(|node| {
                if node.kind == ElementKind::Message && !node.is_thinking() && !node.text.is_empty() {
                    Some(json!({"id":node.id, "kind":"message", "role":node.str_attr(attr::ROLE), "text":node.text}))
                } else if node.is_waiting_approval() {
                    Some(json!({"id":node.id, "kind":"approval", "title":node.str_attr(attr::TITLE), "text":node.text}))
                } else { None }
            }).collect::<Vec<_>>()
        });
        let side = session.side.values().map(|record| json!({"id":record.id, "question":record.question, "answer":record.answer, "running":record.running()})).collect::<Vec<_>>();
        let state = match session.harness.state() {
            SessionState::Idle => "Ready",
            SessionState::Running => "Reply streaming",
            SessionState::Waiting => "Needs your approval",
            SessionState::Closed => "Closed",
        };
        let sessions = self.sessions.each_ref().map(|session| json!({"id":session.id, "title":session.title}));
        json!({"id":session.id, "title":session.title, "epoch":self.epoch, "mode":self.mode, "sessions":sessions,
            "attachment":session.attachment.as_ref().map(|(name, _)| name), "rows":rows, "side":side, "state":state})
    }

    pub async fn handle(&mut self, intent: Intent) -> Result<()> {
        if intent.session != self.sessions[self.active].id || intent.epoch != self.epoch {
            return fail(Errc::Conflict, "The workspace switched before the intent arrived");
        }
        let session = &mut self.sessions[self.active];
        match intent.action {
            Action::Switch { target } => {
                let index = self.sessions.iter().position(|s| s.id == target).ok_or_else(|| Error::new(Errc::NotFound, "Unknown session"))?;
                if index != self.active {
                    self.active = index;
                    self.epoch += 1;
                }
            }
            Action::Attach { name, data } => {
                if name.is_empty() || name.len() > 255 || name.chars().any(|c| c.is_control() || matches!(c, '/' | '\\')) || data.len() > MAX_PNG.div_ceil(3) * 4 {
                    return fail(Errc::InvalidArgument, "Invalid attachment name or size");
                }
                let data = STANDARD.decode(data).map_err(|_| Error::new(Errc::Parse, "Invalid attachment encoding"))?;
                if data.len() > MAX_PNG || !data.starts_with(b"\x89PNG\r\n\x1a\n") {
                    return fail(Errc::InvalidArgument, "Choose a PNG image under 1 MiB");
                }
                let mut file = tempfile::Builder::new().suffix(".png").tempfile_in(self.workspace)?;
                file.write_all(&data)?;
                session.attachment = Some((name, file));
            }
            Action::RemoveAttachment => { session.attachment = None; }
            Action::Prompt { text } => {
                let text = prompt_text(text)?;
                let mut prompt = Prompt { text, by: "workspace-host".into(), ..Default::default() };
                if let Some((_, file)) = &session.attachment {
                    let path = file.path().to_owned();
                    prompt.attachments.push(Attachment { path: path.clone(), mime: Some("image/png".into()) });
                    prompt.editor_files = DraftAttachments { images: BTreeMap::from([(1, path)]), ..Default::default() };
                }
                session.harness.send(prompt).await?;
                // Keep the accepted attachment path valid for journal projection until teardown.
                if let Some((_, file)) = session.attachment.take() { file.keep().map_err(|error| error.error)?; }
            }
            Action::Answer { decision, allow } => {
                let waiting = session.journal.inner.with_dom(|dom| dom.get(decision).is_some_and(|node| node.is_waiting_approval()));
                if !waiting || session.harness.state() != SessionState::Waiting {
                    return fail(Errc::Conflict, "This session no longer has that approval waiting");
                }
                let value = if allow { "allow_once" } else { "deny" };
                session.harness.answer(decision, Answer { values: vec![value.into()], by: "workspace-host".into(), reason: None }).await?;
            }
            Action::SideQuestion { question } => {
                let record = session.harness.btw(prompt_text(question)?, None).await?;
                session.side.insert(record.id.clone(), record);
            }
        }
        for session in &mut self.sessions {
            while let Ok(event) = session.events.try_recv() { session.apply_event(event); }
        }
        Ok(())
    }
}

fn prompt_text(text: String) -> Result<String> {
    if text.trim().is_empty() || text.len() > MAX_TEXT {
        return fail(Errc::InvalidArgument, "Empty or oversized message");
    }
    Ok(text)
}
