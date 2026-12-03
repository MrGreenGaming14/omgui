use std::sync::{Arc, Weak};

use iced::Task;
use omgui_bus::{SessionId, SessionWriter};
use omgui_contracts::harness::HarnessSession;
use omgui_core::{Dom, Draft, Value, attr};
use omgui_util::error::{Errc, Error, Result};

use super::{Msg, Session, maybe_restart};
use crate::app::{App, Message};

// Only explicit stopped-session edits create this marker. Include the desktop
// identity so a copied journal cannot initiate a rename of its source.
const OFFLINE_TITLE: &str = "x-offline-native-title";

fn edit(writer: &SessionWriter, prepare: impl Fn(&Dom) -> Result<Vec<Draft>>) -> Result<()> {
    loop {
        let (revision, drafts) = writer.with_dom(|dom| (dom.seq(), prepare(dom)));
        let drafts = drafts?;
        if drafts.is_empty() { return Ok(()) }
        match writer.commit_batch_if_revision(revision, drafts) {
            Err(error) if error.code == Errc::Conflict => continue,
            result => return result,
        }
    }
}

pub(super) fn store_offline(writer: &SessionWriter, name: &str) -> Result<()> {
    edit(writer, |dom| {
        let root = dom.root().ok_or_else(|| Error::new(Errc::Closed, "The session has no root"))?;
        let mut drafts = vec![Draft::set(root.id, attr::TITLE, name)];
        if let (Some(host), Some(native)) = (root.str_attr(attr::ID), root.str_attr(attr::NATIVE_ID)) {
            drafts.push(Draft::set(root.id, OFFLINE_TITLE, Value::List(vec![host.into(), native.into(), name.into()])));
        } else if root.attr(OFFLINE_TITLE).is_some() {
            drafts.push(Draft::clear(root.id, OFFLINE_TITLE));
        }
        Ok(drafts)
    })
}

pub(super) fn restore(app: &mut App, id: &SessionId) -> Task<Message> {
    let Some(session) = app.sessions.get(id.as_str()) else { return Task::none() };
    let Some(harness) = session.live_harness().cloned() else { return Task::none() };
    let marker = session.with_journal(|dom| dom.root()?.attr(OFFLINE_TITLE).cloned());
    let Some([host, destination, title]) = marker.as_ref().and_then(Value::as_list) else { return Task::none() };
    if host.as_str() != Some(id.as_str()) { return Task::none() }
    let (Some(destination), Some(title)) = (destination.as_str(), title.as_str()) else { return Task::none() };
    rename(app, id.clone(), harness, title.to_owned(), Some(destination.to_owned()))
}

pub(super) fn rename(app: &mut App, id: SessionId, harness: Arc<dyn HarnessSession>, title: String, destination: Option<String>) -> Task<Message> {
    let operation = Operation::begin(app.sessions.get_mut(id.as_str()).expect("the open session"), &harness);
    Task::perform(async move {
        match destination {
            Some(destination) => harness.restore_offline_title(&destination, &title).await,
            None => harness.rename(title).await,
        }.map_err(|error| error.msg)
    }, move |result| Message::Sessions(Msg::Renamed(id.clone(), operation.clone(), result)))
}

#[derive(Clone)]
pub struct Operation {
    binding: Weak<dyn HarnessSession>,
    marker: Option<Value>,
}

impl Operation {
    pub(super) fn begin(session: &mut Session, harness: &Arc<dyn HarnessSession>) -> Self {
        session.pending_renames += 1;
        Self {
            binding: Arc::downgrade(harness),
            marker: session.with_journal(|dom| dom.root()?.attr(OFFLINE_TITLE).cloned()),
        }
    }

    pub(super) fn finish(&self, app: &mut App, id: &SessionId, accepted: bool) -> bool {
        let Some(session) = app.sessions.get_mut(id.as_str()) else { return false };
        if !session.harness.as_ref().is_some_and(|h| Weak::ptr_eq(&self.binding, &Arc::downgrade(h))) { return false }
        session.pending_renames -= 1;
        if accepted && let (Some(marker), Some(writer)) = (&self.marker, session.writer.clone()) {
            app.report("Can't settle the offline rename", edit(&writer, |dom| {
                Ok(dom.root().filter(|root| root.attr(OFFLINE_TITLE) == Some(marker))
                    .map(|root| Draft::clear(root.id, OFFLINE_TITLE)).into_iter().collect())
            }));
        }
        true
    }
}

pub(super) fn finished(app: &mut App, id: &SessionId, operation: Operation, result: Result<(), String>) -> Task<Message> {
    if !operation.finish(app, id, result.is_ok()) { return Task::none() }
    app.report("Can't rename session", result);
    maybe_restart(app, id)
}
