use crate::sessions::StateAccess as _;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use iced::widget::{button, column, container, row, rule, space};
use iced::{Alignment, Element, Fill, Subscription, Task};
use omgui_bus::SessionId;
use omgui_contracts::harness::{Feature, HarnessSession, Prompt, SubagentTranscript};
use omgui_core::{ElementKind, JobKind, JobStatus, Node, NodeId, Op, attr};
use omgui_util::error::Errc;

use super::agents::{job_label, job_status, subagent};
use crate::app::{App, Message};
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{SpaceRole as Sp, TextRole as T, sp};
use crate::kit::widgets::{Tab, badge, card, label, tab_scroll, tab_strip};
use crate::sessions::{self, Change, Session};

#[derive(Clone, Debug)]
pub enum Msg {
    Select(Option<String>), Close(String), Cancel(String), Poll,
    Loaded { parent: String, child: String, generation: u64, result: Result<SubagentTranscript, String> },
    Sent { parent: String, child: String, generation: u64, text: String, result: Result<(), (bool, String)> },
    Cancelled { parent: String, child: String, result: Result<bool, String> },
}

impl crate::app::FeatureMsg for Msg {
    fn update(self, app: &mut crate::app::App) -> iced::Task<crate::app::Message> { update(app, self) }
}


struct Child {
    id: String, generation: u64, job: Option<NodeId>, title: String, tab_label: String, status: Option<JobStatus>,
    harness: Option<String>, model: Option<String>, waiting: bool,
    delegated: bool, addressable: bool, addressable_stale: bool, loading: bool, refetch: bool, fetch_error: Option<String>,
}

impl Child {
    fn new(id: String, job: Option<&Node>) -> Self {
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

    fn set_title(&mut self, title: String) {
        self.tab_label = if self.delegated { omgui_util::text::ellipsize(&title, 48) } else { format!("{title} · {}", self.id) };
        self.title = title;
    }
    fn live(&self) -> bool { self.addressable || self.status == Some(JobStatus::Running) }

    fn status_badge(&self) -> Option<Element<'_, Message>> {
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
pub struct Tabs { tabs: Vec<Child>, selected: Option<String>, dismissed: HashSet<String> }

#[derive(Default)]
pub struct State { next_generation: u64 }

/// Reaches this feature's state in [`App`](crate::app::App).
pub trait StateAccess {
    fn subagents(&self) -> &State;
    fn subagents_mut(&mut self) -> &mut State;
}

impl StateAccess for crate::app::App {
    fn subagents(&self) -> &State { self.state() }
    fn subagents_mut(&mut self) -> &mut State { self.state_mut() }
}


fn own(msg: Msg) -> Message { Message::from(msg) }

fn active(app: &App) -> Option<String> { app.sessions().active.as_ref().map(ToString::to_string) }

fn key(parent: &str, child: &str) -> SessionId { SessionId::from(format!("subagent:{parent}:{child}")) }

fn tabs_mut<'a>(app: &'a mut App, parent: &str) -> Option<&'a mut Tabs> { app.sessions_mut().get_mut(parent).map(|s| &mut s.subagents) }

fn child<'a>(app: &'a mut App, parent: &str, child: &str) -> Option<&'a mut Child> { tabs_mut(app, parent)?.tabs.iter_mut().find(|t| t.id == child) }

fn selected<'a>(app: &'a App, parent: &str) -> Option<&'a Child> {
    let p = &app.sessions().get(parent)?.subagents;
    p.tabs.iter().find(|t| Some(&t.id) == p.selected.as_ref())
}

pub fn showing_child(app: &App) -> bool { active(app).is_some_and(|p| selected(app, &p).is_some()) }

pub(crate) fn decision_session(app: &App) -> Option<&str> {
    let parent = app.sessions().active.as_ref()?.as_str();
    match selected(app, parent) {
        Some(child) if child.delegated => Some(&child.id),
        Some(_) => None,
        None => Some(parent),
    }
}

fn transcript<'a>(app: &'a App, parent: &str, child: &str) -> Option<&'a Session> {
    if app.sessions().get(parent).is_some_and(|s| s.subagents.tabs.iter().any(|tab| tab.id == child && tab.delegated))
        && let Some(session) = app.sessions().get(child)
    {
        return Some(session);
    }
    app.sessions().get(key(parent, child).as_str())
}

fn capability(app: &App, parent: &str, feature: Feature) -> Option<Arc<dyn HarnessSession>> {
    let harness = app.sessions().get(parent)?.harness.clone()?;
    app.services.harnesses.has(harness.harness(), feature).then_some(harness)
}

fn transcript_harness(app: &App, parent: &str) -> Option<Arc<dyn HarnessSession>> {
    capability(app, parent, Feature::SubagentTranscripts).or_else(|| capability(app, parent, Feature::SubagentMessages))
}

fn fetch(app: &mut App, parent: &str, id: &str) -> Task<Message> {
    if child(app, parent, id).is_some_and(|tab| tab.delegated) {
        if transcript(app, parent, id).is_some() { return Task::none(); }
        return match app.services.library.load(id) {
            Ok(dom) => sessions::load_child(app, &key(parent, id), &SessionId::from(parent), Arc::unwrap_or_clone(dom)),
            Err(_) => Task::none(),
        };
    }
    let Some(harness) = transcript_harness(app, parent) else { return Task::none() };
    let Some(tab) = child(app, parent, id) else { return Task::none() };
    if tab.loading {
        tab.refetch = true;
        return Task::none();
    }
    (tab.loading, tab.refetch) = (true, false);
    let (generation, parent, child, id) = (tab.generation, parent.to_owned(), id.to_owned(), id.to_owned());
    Task::perform(async move { harness.subagent_transcript(&id).await.map_err(|e| e.msg) }, move |result| {
        own(Msg::Loaded { parent: parent.clone(), child: child.clone(), generation, result })
    })
}

fn refresh_selected(app: &mut App, poll: bool) -> Task<Message> {
    let Some(parent) = active(app) else { return Task::none() };
    let due = selected(app, &parent).filter(|t| t.live() || (!poll && transcript(app, &parent, &t.id).is_none())).map(|t| t.id.clone());
    due.map_or_else(Task::none, |id| fetch(app, &parent, &id))
}

fn is_delegation(job: &Node) -> bool {
    job.kind == ElementKind::Job && job.str_attr(attr::KIND) == Some(JobKind::Subagent.as_str()) && job.attr(attr::DELEGATED_ACCESS).is_some()
}

fn track(app: &mut App, parent: &str, mut child: Child) {
    app.subagents_mut().next_generation += 1;
    child.generation = app.subagents().next_generation;
    let Some(tabs) = tabs_mut(app, parent) else { return };
    if let Some(tab) = tabs.tabs.iter_mut().find(|t| t.id == child.id) {
        if child.job < tab.job { return }
        tab.job = child.job;
        tab.set_title(child.title);
        tab.status = child.status.or(tab.status);
        tab.waiting = child.waiting;
    } else if !tabs.dismissed.contains(&child.id) {
        tabs.tabs.push(child);
    }
}

fn restore(app: &mut App, parent: &str) {
    let Some(session) = app.sessions().get(parent) else { return };
    let children: Vec<_> = session.dom.iter().filter(|job| is_delegation(job) && job.bool_attr(attr::DELEGATION_DETACHED) != Some(true)).filter_map(|job| {
        let id = job.str_attr(attr::ID)?.to_owned();
        let mut child = Child::new(id, Some(job));
        if child.live() && !crate::tools::starting_delegation(app, &child.id) { child.status = Some(JobStatus::Cancelled); }
        Some(child)
    }).collect();
    for child in children { track(app, parent, child); }
}

pub fn open_child(app: &mut App, id: String) -> Task<Message> {
    let Some(parent) = active(app) else { return Task::none() };
    let job = subagent(app, |n| n.str_attr(attr::ID) == Some(id.as_str()));
    if job.is_some_and(|job| job.bool_attr(attr::DELEGATION_DETACHED) == Some(true)) {
        return sessions::open(app, SessionId::from(id.as_str()));
    }
    let mut child = Child::new(id.clone(), job);
    if child.delegated && child.live() && !crate::tools::starting_delegation(app, &id) { child.status = Some(JobStatus::Cancelled); }
    let Some(tabs) = tabs_mut(app, &parent) else { return Task::none() };
    tabs.dismissed.remove(&id);
    tabs.selected = Some(id.clone());
    track(app, &parent, child);
    fetch(app, &parent, &id)
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Poll => refresh_selected(app, true),
        Msg::Select(id) => {
            if let Some(tabs) = active(app).and_then(|p| tabs_mut(app, &p)) { tabs.selected = id.filter(|id| tabs.tabs.iter().any(|t| t.id == *id)) }
            refresh_selected(app, false)
        }
        Msg::Close(id) => {
            let Some(parent) = active(app) else { return Task::none() };
            if let Some(tabs) = tabs_mut(app, &parent) {
                if tabs.tabs.iter().any(|tab| tab.id == id && tab.delegated) { tabs.dismissed.insert(id.clone()); }
                tabs.tabs.retain(|t| t.id != id);
                tabs.selected = tabs.selected.take().filter(|s| *s != id);
            }
            sessions::close(app, key(&parent, &id).as_str(), false)
        }
        Msg::Cancel(id) => {
            let Some(parent) = active(app) else { return Task::none() };
            if child(app, &parent, &id).is_some_and(|tab| tab.delegated)
                || subagent(app, |job| job.str_attr(attr::ID) == Some(id.as_str()) && job.attr(attr::DELEGATED_ACCESS).is_some()).is_some()
            {
                return crate::tools::cancel_delegation(app, &parent, &id);
            }
            let Some(harness) = capability(app, &parent, Feature::CancelSubagent) else { return Task::none() };
            let addressable = child(app, &parent, &id).is_some_and(|c| c.addressable);
            let job = subagent(app, |job| job.str_attr(attr::ID) == Some(id.as_str()));
            if !can_stop_child(job, addressable) { return Task::none() }
            let child = id.clone();
            Task::perform(async move { harness.cancel_subagent(&id).await.map_err(|e| e.msg) }, move |result| {
                own(Msg::Cancelled { parent: parent.clone(), child: child.clone(), result })
            })
        }
        Msg::Cancelled { parent, child: id, result } => {
            match result {
                Ok(true) => return fetch(app, &parent, &id),
                Ok(false) => app.notify(format!("{id} is no longer running")),
                Err(error) => app.notify(error),
            }
            Task::none()
        }
        Msg::Loaded { parent, child: id, generation, result } => {
            let Some(tab) = child(app, &parent, &id).filter(|t| t.generation == generation) else { return Task::none() };
            tab.loading = false;
            let refetch = std::mem::take(&mut tab.refetch);
            match result {
                Ok(read) => {
                    tab.fetch_error = None;
                    if !std::mem::take(&mut tab.addressable_stale) { tab.addressable = read.addressable }
                    let key = key(&parent, &id);
                    let loaded = if transcript(app, &parent, &id).is_none_or(|s| s.dom != read.dom) { sessions::load_child(app, &key, &SessionId::from(parent.as_str()), read.dom) } else { Task::none() };
                    return Task::batch([loaded, if refetch { fetch(app, &parent, &id) } else { Task::none() }]);
                }
                Err(error) => tab.fetch_error = Some(error),
            }
            if refetch { fetch(app, &parent, &id) } else { Task::none() }
        }
        Msg::Sent { parent, child: id, generation, text, result } => {
            let key = key(&parent, &id);
            if let Some(session) = app.sessions_mut().get_mut(key.as_str()) { session.sent = false }
            let Some(tab) = child(app, &parent, &id).filter(|t| t.generation == generation) else { return Task::none() };
            tab.addressable_stale = tab.loading;
            if let Err((closed, _)) = &result { tab.addressable &= !closed }
            let after = match result {
                Ok(()) => crate::chat::release(app, &key),
                Err((_, error)) => {
                    app.notify(error);
                    crate::chat::unsent(app, Some(&key), &text)
                }
            };
            Task::batch([after, fetch(app, &parent, &id)])
        }
    }
}

fn split(app: &App, key: &SessionId) -> Option<(String, String)> {
    let sessions::Source::Child { parent } = &app.sessions().get(key.as_str())?.source else { return None };
    let id = key.as_str().strip_prefix(&format!("subagent:{parent}:"))?;
    Some((parent.to_string(), id.to_owned()))
}

pub fn can_send(app: &App, key: &SessionId) -> Result<(), String> {
    let Some((parent, id)) = split(app, key) else { return Err(String::new()) };
    let parent_session = app.sessions().get(&parent).ok_or_else(String::new)?;
    if let Some(reason) = parent_session.binding_send_block() { return Err(reason.to_owned()); }
    let tab = parent_session.subagents.tabs.iter().find(|tab| tab.id == id);
    match tab {
        Some(_) if capability(app, &parent, Feature::SubagentMessages).is_none() => Err(String::new()),
        Some(c) if c.addressable => Ok(()),
        Some(c) => Err(match c.status {
            Some(JobStatus::Done | JobStatus::Error | JobStatus::Cancelled) => format!("{} has finished, so OMP no longer accepts messages for it. Its conversation stays readable here.", c.id),
            _ => format!("{} isn't accepting messages right now. Its conversation stays readable here.", c.id),
        }),
        None => Err(String::new()),
    }
}

pub fn send(app: &mut App, key: &SessionId, prompt: Prompt) -> Task<Message> {
    let Some((parent, id)) = split(app, key) else { return Task::none() };
    let ready = can_send(app, key);
    let Some(harness) = capability(app, &parent, Feature::SubagentMessages).filter(|_| ready.is_ok()) else {
        if let Err(reason) = ready && !reason.is_empty() { app.notify(reason) }
        return crate::chat::unsent(app, Some(key), &prompt.text);
    };
    let Some(generation) = child(app, &parent, &id).map(|t| t.generation) else { return Task::none() };
    if let Some(session) = app.sessions_mut().get_mut(key.as_str()) { session.sent = true }
    let (text, sent, to) = (prompt.text.clone(), prompt.text, id.clone());
    Task::perform(async move { harness.message_subagent(&to, text).await.map_err(|e| (e.code == Errc::Closed, e.msg)) }, move |result| {
        own(Msg::Sent { parent: parent.clone(), child: id.clone(), generation, text: sent.clone(), result })
    })
}

pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    match change {
        Change::Activated(Some(id)) => {
            restore(app, id.as_str());
            refresh_selected(app, false)
        }
        Change::Activated(_) => refresh_selected(app, false),
        Change::Loaded(id) => {
            restore(app, id.as_str());
            if app.sessions().is_active(id.as_str()) || shows_delegation(app, id) {
                refresh_selected(app, false)
            } else {
                Task::none()
            }
        }
        Change::Closed(id) if shows_delegation(app, id) => refresh_selected(app, false),
        Change::TurnStarted { session, .. } if app.sessions().is_active(session.as_str()) => refresh_selected(app, false),
        Change::Patch(session, patch) => {
            let Some(node) = app.sessions().get(session.as_str()).and_then(|s| s.dom.get(patch.node)) else { return Task::none() };
            if node.kind != ElementKind::Job || node.str_attr(attr::KIND).and_then(JobKind::parse) != Some(JobKind::Subagent) {
                return Task::none();
            }
            let Some(id) = node.str_attr(attr::ID).filter(|id| !id.is_empty()).map(str::to_owned) else { return Task::none() };
            if node.bool_attr(attr::DELEGATION_DETACHED) == Some(true) {
                if let Some(tabs) = tabs_mut(app, session.as_str()) {
                    tabs.tabs.retain(|tab| tab.id != id);
                    tabs.selected = tabs.selected.take().filter(|selected| selected != &id);
                }
                return Task::none();
            }
            if is_delegation(node) && matches!(patch.op, Op::Insert { .. }) {
                let child = Child::new(id, Some(node));
                track(app, session.as_str(), child);
                return Task::none();
            }
            let status = job_status(node);
            let waiting = node.bool_attr(attr::WAITING_FOR_INPUT).unwrap_or_default();
            let title = node.str_attr(attr::TITLE).or_else(|| node.str_attr(attr::AGENT)).filter(|t| !t.is_empty()).map(str::to_owned);
            let Some(tab) = child(app, session.as_str(), &id) else { return Task::none() };
            // A resumed agent can keep its native ID across multiple job rows.
            if tab.job.is_some_and(|latest| patch.node < latest) { return Task::none() }
            tab.job = Some(patch.node);
            if let Some(title) = title {
                tab.set_title(title);
            }
            let ended = |s: Option<JobStatus>| matches!(s, Some(JobStatus::Done | JobStatus::Error | JobStatus::Cancelled));
            let just_ended = !ended(tab.status) && ended(Some(status));
            tab.status = Some(status);
            tab.waiting = waiting;
            if just_ended { fetch(app, session.as_str(), &id) } else { Task::none() }
        }
        _ => Task::none(),
    }
}

fn shows_delegation(app: &App, id: &SessionId) -> bool {
    active(app).and_then(|parent| selected(app, &parent)).is_some_and(|tab| tab.delegated && tab.id == id.as_str())
}

pub fn subscription(app: &App) -> Subscription<Message> {
    let poll = active(app).is_some_and(|p| transcript_harness(app, &p).is_some() && selected(app, &p).is_some_and(Child::live));
    if poll { iced::time::every(Duration::from_secs(1)).map(|_| own(Msg::Poll)) } else { Subscription::none() }
}

pub fn detach(app: &mut App, reference: String) -> Task<Message> {
    let job = subagent(app, |n| n.str_attr(attr::SESSION) == Some(reference.as_str())).map(|n| job_label(n).to_owned());
    match sessions::open_copy(app, &reference, job) {
        Ok((id, loaded)) => Task::batch([loaded, crate::shell::windows::detach_transcript(app, id)]),
        Err(error) => {
            app.notify(error);
            Task::none()
        }
    }
}

pub fn view_center<'a>(app: &'a App, conversation: Element<'a, Message>) -> Element<'a, Message> {
    let Some((parent_id, parent)) = app.sessions().active.as_ref().and_then(|id| Some((id.as_str(), app.sessions().get(id.as_str())?))) else { return conversation };
    let Some(tabs) = Some(&parent.subagents).filter(|t| !t.tabs.is_empty()) else { return conversation };
    let title = parent.summary().map_or("Conversation", |s| s.title.as_str());
    let select = |id: Option<String>| own(Msg::Select(id));
    let tab = Tab { label: title, icon: Some(Icon::Bot), active: tabs.selected.is_none(), on: select(None), id: None, trailing: None };
    let children = tabs.tabs.iter().map(|c| {
        let close = button(tinted(Icon::X, T::Caption, Tone::Muted)).on_press(own(Msg::Close(c.id.clone()))).style(style::button(ButtonKind::Ghost)).padding(sp(Sp::Xs) / 2.0);
        let trailing = if c.delegated {
            let (harness, model) = app.sessions().harness_model(&c.id);
            let harness = harness.or(c.harness.as_deref()).map(|id| app.services.harnesses.label(id)).unwrap_or("Delegated");
            let model = model.or(c.model.as_deref()).unwrap_or("Default model");
            let target = badge(format!("{harness} · {model}"), Tone::Muted);
            row![target, c.status_badge(), close].spacing(sp(Sp::Xs)).align_y(Alignment::Center).into()
        } else {
            close.into()
        };
        Tab { label: c.tab_label.as_str(), icon: Some(Icon::Cpu), active: tabs.selected.as_deref() == Some(c.id.as_str()), on: select(Some(c.id.clone())), id: None, trailing: Some(trailing) }
    });
    let strip = tab_scroll(tab_strip(std::iter::once(tab).chain(children)));
    let strip = container(strip).style(style::container(Surface::Side)).padding([sp(Sp::Xs), sp(Sp::S)]).width(Fill);
    let body = selected(app, parent_id).map_or(conversation, |c| view_child(app, parent_id, parent, c));
    column![strip, container(body).height(Fill)].into()
}

fn can_stop_child(job: Option<&omgui_core::Node>, addressable: bool) -> bool {
    job.is_some_and(sessions::can_stop_job) || (addressable && job.is_none_or(sessions::allows_cancel))
}

fn view_child<'a>(app: &'a App, parent_id: &'a str, parent: &'a Session, c: &'a Child) -> Element<'a, Message> {
    let readable = transcript_harness(app, parent_id).is_some();
    let cancellable = can_stop_child(c.job.and_then(|node| parent.dom.get(node)), c.addressable);
    let syncing = (readable && c.loading).then(|| label("Syncing…", T::Caption, Tone::Faint));
    let stop = (if c.delegated { c.live() } else { cancellable && capability(app, parent_id, Feature::CancelSubagent).is_some() }).then(|| {
        button(label("Stop", T::Caption, Tone::Danger)).on_press(own(Msg::Cancel(c.id.clone()))).style(style::button(ButtonKind::Ghost)).padding([sp(Sp::Xs) / 2.0, sp(Sp::S)])
    });
    let header = row![label(c.title.as_str(), T::Body, Tone::Normal), c.status_badge(), space().width(Fill), syncing, stop];
    let header = container(header.spacing(sp(Sp::S)).align_y(Alignment::Center)).padding([sp(Sp::Xs), sp(Sp::M)]).width(Fill);
    let note = |title: &'a str, body: String| -> Element<'a, Message> {
        container(card(column![label(title, T::Label, Tone::Normal), label(body, T::Caption, Tone::Muted)].spacing(sp(Sp::Xs)))).padding([sp(Sp::S), sp(Sp::M)]).width(Fill).into()
    };
    let explanation = if c.delegated {
        None
    } else if parent.harness.is_none() {
        Some(note("Parent session is paused", "Resume the parent session to refresh its subagent transcripts.".to_owned()))
    } else if !readable {
        let harness = app.services.harnesses.label(parent.harness_id().unwrap_or_default());
        Some(note("Subagent messaging not supported", format!("{harness} doesn't let Oh My GUI message its subagents. Use Transcript in the Agents tab to read a copy.")))
    } else {
        None
    };
    let error_box = |error: &'a str| container(label(error, T::Caption, Tone::Danger)).padding([sp(Sp::Xs), sp(Sp::S)]).style(style::container(Surface::ErrorBox)).width(Fill);
    let empty = |text: &'a str| -> Element<'a, Message> { container(label(text, T::Label, Tone::Muted)).center(Fill).into() };
    let key = c.delegated.then(|| app.sessions().open.get_key_value(c.id.as_str())).flatten()
        .or_else(|| app.sessions().open.get_key_value(key(parent_id, &c.id).as_str())).map(|(key, _)| key);
    let transcript: Element<'a, Message> = match key {
        Some(key) => crate::chat::view(app, Some(key)),
        None if readable || c.delegated => empty(if c.loading { "Loading subagent transcript…" } else { "No transcript loaded" }),
        None => space().height(Fill).into(),
    };
    let line = || rule::horizontal(1).style(style::rule);
    column![header, line(), explanation, c.fetch_error.as_deref().map(error_box), container(transcript).width(Fill).height(Fill)].height(Fill).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resumed_job_drives_open_tab_polling_after_an_old_job_patch() {
        let mut test = crate::app::tests::TestApp::test("fake");
        let parent = test.session("launch agent");
        let session = test.app.sessions().get(&parent).unwrap();
        let sink = session.writer.clone().unwrap();
        let writer = omgui_core::DomWriter::new(&*sink);
        let root = session.dom.root().unwrap().id;
        let job = |status: &str| writer.insert(root, ElementKind::Job,
            [(attr::KIND, "subagent"), (attr::ID, "worker"), (attr::STATUS, status)], "").unwrap();
        let old = job("done");
        let resumed = job("running");
        test.until("both agent executions arrived", |app| app.sessions().get(&parent).unwrap().dom.contains(resumed));
        let open = open_child(&mut test.app, "worker".into());
        test.run(open);
        let tab = selected(&test.app, &parent).unwrap();
        assert_eq!(tab.job, Some(resumed));
        assert!(tab.live());
        writer.set(old, attr::TITLE, "Old execution").unwrap();
        test.until("the old execution updated", |app| app.sessions().get(&parent).unwrap().dom.get(old).unwrap().str_attr(attr::TITLE).is_some());
        let tab = selected(&test.app, &parent).unwrap();
        assert_eq!(tab.status, Some(JobStatus::Running));
        assert_ne!(tab.title, "Old execution");
    }
}
