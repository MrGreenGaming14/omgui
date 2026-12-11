//! A session's subagent tabs: the children it shows and which one is selected.

use std::collections::HashSet;

use iced::Element;
use omgui_bus::SessionId;
use omgui_core::{ElementKind, JobKind, JobStatus, Node, NodeId, attr};

use super::jobs::{job_label, job_status};
use super::{Session, Source};
use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::style::Tone;
use omgui_ui_kit::widgets::badge;
use crate::sessions::StateAccess as _;

pub struct Child {
    pub id: String, pub generation: u64, pub job: Option<NodeId>, pub title: String, pub tab_label: String, pub status: Option<JobStatus>,
    pub harness: Option<String>, pub model: Option<String>, pub waiting: bool,
    pub delegated: bool, pub addressable: bool, pub addressable_stale: bool, pub loading: bool, pub refetch: bool, pub fetch_error: Option<String>,
}

impl Child {
    pub fn new(id: String, job: Option<&Node>) -> Self {
        let mut child = Self {
            title: String::new(), tab_label: String::new(), generation: 0,
            job: job.map(|node| node.id), status: job.map(job_status),
            harness: job.and_then(|job| job.str_attr(attr::HARNESS)).map(str::to_owned),
            model: job.and_then(|job| job.str_attr(attr::MODEL)).map(str::to_owned),
            waiting: job.and_then(|job| job.bool_attr(attr::WAITING_FOR_INPUT)).unwrap_or_default(),
            delegated: job.is_some_and(is_delegation), addressable: false, addressable_stale: false,
            loading: false, refetch: false, fetch_error: None,
            id,
        };
        child.set_title(job.map_or(child.id.as_str(), job_label).to_owned());
        child
    }

    pub fn set_title(&mut self, title: String) {
        self.tab_label = if self.delegated { omgui_util::text::ellipsize(&title, 48) } else { format!("{title} · {}", self.id) };
        self.title = title;
    }
    pub fn live(&self) -> bool { self.addressable || self.status == Some(JobStatus::Running) }

    pub fn status_badge(&self) -> Option<Element<'_, Message>> {
        let status = self.status?;
        let (caption, tone) = match status {
            JobStatus::Running if self.waiting => ("Waiting for input", Tone::Warn),
            JobStatus::Done => (status.as_str(), Tone::Ok),
            JobStatus::Error => (status.as_str(), Tone::Danger),
            _ => (status.as_str(), Tone::Muted),
        };
        Some(badge(caption, tone))
    }
}

#[derive(Default)]
pub struct Tabs { pub tabs: Vec<Child>, pub selected: Option<String>, pub dismissed: HashSet<String> }

pub fn is_delegation(job: &Node) -> bool {
    job.kind == ElementKind::Job && job.str_attr(attr::KIND) == Some(JobKind::Subagent.as_str()) && job.attr(attr::DELEGATED_ACCESS).is_some()
}

const CHILD_PREFIX: &str = "subagent:";

pub fn synthetic_id(parent: &str, child: &str) -> String { format!("{CHILD_PREFIX}{parent}:{child}") }

pub fn split_key(app: &App, key: &SessionId) -> Option<(String, String)> {
    let Source::Child { parent } = &app.sessions().get(key.as_str())?.source else { return None };
    let child = key.as_str().strip_prefix(CHILD_PREFIX)?.strip_prefix(parent.as_str())?.strip_prefix(':')?;
    Some((parent.to_string(), child.to_owned()))
}

/// A delegated child uses its live session when open, otherwise the loaded child transcript.
pub fn open_transcript<'a>(app: &'a App, parent: &str, child: &str, delegated: bool) -> Option<(&'a SessionId, &'a Session)> {
    let open = &app.sessions().open;
    if delegated && let Some(transcript) = open.get_key_value(child) {
        return Some(transcript);
    }
    open.get_key_value(synthetic_id(parent, child).as_str())
}

pub fn selected<'a>(app: &'a App, parent: &str) -> Option<&'a Child> {
    let p = &app.sessions().get(parent)?.subagents;
    p.tabs.iter().find(|t| Some(&t.id) == p.selected.as_ref())
}

pub fn showing_child(app: &App) -> bool { app.sessions().active.as_ref().is_some_and(|p| selected(app, p.as_str()).is_some()) }

/// The session whose decisions the chat shows: the active one, or its selected delegated child.
pub fn decision_session(app: &App) -> Option<&str> {
    if let Some(session) = super::focused_chat(app) { return Some(session) }
    let parent = app.sessions().active.as_ref()?.as_str();
    match selected(app, parent) {
        Some(child) if child.delegated => Some(&child.id),
        Some(_) => None,
        None => Some(parent),
    }
}
