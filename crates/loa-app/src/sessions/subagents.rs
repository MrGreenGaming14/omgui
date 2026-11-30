//! Subagent tabs over a parent conversation: live transcript polling and messaging; read-only transcript windows.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use iced::widget::{button, column, container, row, rule, scrollable, space, text_input};
use iced::{Alignment, Element, Fill, Subscription, Task};
use loa_bus::Listing;
use loa_contracts::harness::{Feature, HarnessSession, SubagentTranscript};
use loa_contracts::session::SessionSummary;
use loa_core::{Dom, ElementKind, JobKind, JobStatus, MemorySink, attr};
use loa_util::error::Errc;

use super::agents::{job_label, job_status, subagent};
use super::transcript;
use crate::app::{App, Message};
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{SpaceRole as Sp, TextRole as T, sp, text_size as ts};
use crate::kit::widgets::{Tab, badge, card, label, tab_strip, text_button};
use crate::live::Change;

#[derive(Clone, Debug)]
pub enum Msg {
    Select(Option<String>), Close(String), Chat(String, String, transcript::Message), Draft(String, String, String), Send(String, String), Poll,
    /// A transcript read finished; `generation` names the tab that asked.
    Loaded { parent: String, child: String, generation: u64, result: Result<SubagentTranscript, String> },
    /// A message was delivered or refused (`closed`: the subagent no longer takes any).
    Sent { parent: String, child: String, generation: u64, text: String, result: Result<(), (bool, String)> },
}

/// One open subagent tab of a parent conversation. `generation` tells it from a closed tab of the same subagent, so late
/// results are dropped; `addressable_stale`: a send result arrived while a read was in flight, so that read's `addressable` is stale.
struct Child {
    id: String, generation: u64, title: String, tab_label: String, status: Option<JobStatus>, dom: Option<Dom>, chat: transcript::State,
    addressable: bool, addressable_stale: bool, loading: bool, refetch: bool, fetch_error: Option<String>, draft: String, sending: bool, send_error: Option<String>,
}

impl Child {
    fn set_title(&mut self, title: String) {
        self.tab_label = format!("{title} · {}", self.id);
        self.title = title;
    }
    /// The subagent may still take messages: the harness said so, or its job still runs.
    fn live(&self) -> bool { self.addressable || self.status == Some(JobStatus::Running) }
}

/// The open tabs of one parent session and the selected one (`None`: the conversation).
#[derive(Default)]
struct Parent { tabs: Vec<Child>, selected: Option<String> }

#[derive(Default)]
pub struct State { parents: HashMap<String, Parent>, next_generation: u64 }

fn own(msg: Msg) -> Message { Message::Sessions(super::Msg::Subagents(msg)) }

fn active(app: &App) -> Option<String> { app.live.active.as_ref().map(ToString::to_string) }

fn child<'a>(app: &'a mut App, parent: &str, child: &str) -> Option<&'a mut Child> { app.sessions.subagents.parents.get_mut(parent)?.tabs.iter_mut().find(|t| t.id == child) }

fn selected<'a>(app: &'a App, parent: &str) -> Option<&'a Child> {
    let p = app.sessions.subagents.parents.get(parent)?;
    p.tabs.iter().find(|t| Some(&t.id) == p.selected.as_ref())
}

/// The harness of session `parent` when it can message its subagents.
fn messaging(app: &App, parent: &str) -> Option<Arc<dyn HarnessSession>> {
    let harness = app.live.get(parent)?.harness.clone()?;
    app.services.harnesses.adapter(harness.harness()).is_some_and(|a| a.capabilities().has(Feature::SubagentMessages)).then_some(harness)
}

fn fetch(app: &mut App, parent: &str, id: &str) -> Task<Message> {
    let Some(harness) = messaging(app, parent) else { return Task::none() };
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

/// Reads the active session's selected tab again when it is live, or (unless `poll`) not read yet.
fn refresh_selected(app: &mut App, poll: bool) -> Task<Message> {
    let Some(parent) = active(app) else { return Task::none() };
    let due = selected(app, &parent).filter(|t| t.live() || (!poll && t.dom.is_none())).map(|t| t.id.clone());
    due.map_or_else(Task::none, |id| fetch(app, &parent, &id))
}

/// Opens (or selects) the tab of subagent `id` of the active session and reads its transcript.
pub fn open_child(app: &mut App, id: String) -> Task<Message> {
    let Some(parent) = active(app) else { return Task::none() };
    let job = subagent(app, |n| n.str_attr(attr::ID) == Some(id.as_str()));
    let (title, status) = job.map_or_else(|| (id.clone(), None), |job| (job_label(job).to_owned(), Some(job_status(job))));
    let theme = app.shell.theme.clone();
    let state = &mut app.sessions.subagents;
    let tabs = state.parents.entry(parent.clone()).or_default();
    match tabs.tabs.iter_mut().find(|t| t.id == id) {
        Some(tab) => {
            tab.set_title(title);
            tab.status = status.or(tab.status);
        }
        None => {
            state.next_generation += 1;
            let mut chat = transcript::State::new(&theme);
            chat.set_read_only(true);
            let mut tab = Child {
                id: id.clone(), generation: state.next_generation, title: String::new(), tab_label: String::new(), status, dom: None, chat,
                addressable: false, addressable_stale: false, loading: false, refetch: false, fetch_error: None, draft: String::new(), sending: false, send_error: None,
            };
            tab.set_title(title);
            tabs.tabs.push(tab);
        }
    }
    tabs.selected = Some(id.clone());
    fetch(app, &parent, &id)
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Poll => refresh_selected(app, true),
        Msg::Select(id) => {
            if let Some(tabs) = active(app).and_then(|p| app.sessions.subagents.parents.get_mut(&p)) {
                tabs.selected = id.filter(|id| tabs.tabs.iter().any(|t| t.id == *id));
            }
            refresh_selected(app, false)
        }
        Msg::Close(id) => {
            if let Some(tabs) = active(app).and_then(|p| app.sessions.subagents.parents.get_mut(&p)) {
                tabs.tabs.retain(|t| t.id != id);
                tabs.selected = tabs.selected.take().filter(|s| *s != id);
            }
            Task::none()
        }
        Msg::Chat(parent, id, message) => {
            let Some(tab) = child(app, &parent, &id) else { return Task::none() };
            let (task, intent) = tab.chat.update(message);
            if let Some(transcript::Intent::OpenLink(link)) = intent {
                super::open_link(app, &link);
            }
            task.map(move |m| own(Msg::Chat(parent.clone(), id.clone(), m)))
        }
        Msg::Draft(parent, id, text) => {
            if messaging(app, &parent).is_some()
                && let Some(tab) = child(app, &parent, &id).filter(|t| t.addressable && !t.sending)
            {
                tab.draft = text;
            }
            Task::none()
        }
        Msg::Send(parent, id) => {
            let Some(harness) = messaging(app, &parent) else { return Task::none() };
            let Some(tab) = child(app, &parent, &id).filter(|t| t.addressable && !t.sending && !t.draft.trim().is_empty()) else { return Task::none() };
            let text = std::mem::take(&mut tab.draft);
            (tab.sending, tab.send_error) = (true, None);
            let (generation, sent, to) = (tab.generation, text.clone(), id.clone());
            Task::perform(async move { harness.message_subagent(&to, text).await.map_err(|e| (e.code == Errc::Closed, e.msg)) }, move |result| {
                own(Msg::Sent { parent: parent.clone(), child: id.clone(), generation, text: sent.clone(), result })
            })
        }
        Msg::Loaded { parent, child: id, generation, result } => {
            let Some(tab) = child(app, &parent, &id).filter(|t| t.generation == generation) else { return Task::none() };
            tab.loading = false;
            match result {
                Ok(transcript) => {
                    tab.fetch_error = None;
                    if !std::mem::take(&mut tab.addressable_stale) {
                        tab.addressable = transcript.addressable;
                    }
                    if tab.dom.as_ref() != Some(&transcript.dom) {
                        tab.chat.load(&transcript.dom);
                        tab.dom = Some(transcript.dom);
                    }
                }
                Err(error) => tab.fetch_error = Some(error),
            }
            if std::mem::take(&mut tab.refetch) { fetch(app, &parent, &id) } else { Task::none() }
        }
        Msg::Sent { parent, child: id, generation, text, result } => {
            let Some(tab) = child(app, &parent, &id).filter(|t| t.generation == generation) else { return Task::none() };
            (tab.sending, tab.addressable_stale) = (false, tab.loading);
            tab.send_error = result.err().map(|(closed, error)| {
                tab.draft = if tab.draft.trim().is_empty() { text } else { format!("{text}\n{}", tab.draft) };
                tab.addressable &= !closed;
                error
            });
            fetch(app, &parent, &id)
        }
    }
}

/// Follows subagent jobs' titles and statuses into their tabs; reads a tab again once its job ends.
pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    match change {
        Change::Activated(_) => refresh_selected(app, false),
        Change::TurnStarted { session, .. } if app.live.is_active(session.as_str()) => refresh_selected(app, false),
        Change::Closed(id) => {
            app.sessions.subagents.parents.remove(id.as_str());
            Task::none()
        }
        Change::Patch(session, patch) => {
            let Some(node) = app.live.get(session.as_str()).and_then(|s| s.dom.get(patch.node)) else { return Task::none() };
            if node.kind != ElementKind::Job || node.str_attr(attr::KIND).and_then(JobKind::parse) != Some(JobKind::Subagent) {
                return Task::none();
            }
            let Some(id) = node.str_attr(attr::ID).filter(|id| !id.is_empty()).map(str::to_owned) else { return Task::none() };
            let status = job_status(node);
            let title = node.str_attr(attr::TITLE).or_else(|| node.str_attr(attr::AGENT)).filter(|t| !t.is_empty()).map(str::to_owned);
            let Some(tab) = child(app, session.as_str(), &id) else { return Task::none() };
            if let Some(title) = title {
                tab.set_title(title);
            }
            let ended = |s: Option<JobStatus>| matches!(s, Some(JobStatus::Done | JobStatus::Error | JobStatus::Cancelled));
            let just_ended = !ended(tab.status) && ended(Some(status));
            tab.status = Some(status);
            if just_ended { fetch(app, session.as_str(), &id) } else { Task::none() }
        }
        _ => Task::none(),
    }
}

/// Polls the selected tab every second while it is live and the harness can message subagents.
pub fn subscription(app: &App) -> Subscription<Message> {
    let poll = active(app).is_some_and(|p| messaging(app, &p).is_some() && selected(app, &p).is_some_and(Child::live));
    if poll { iced::time::every(Duration::from_secs(1)).map(|_| own(Msg::Poll)) } else { Subscription::none() }
}

/// Opens a read-only copy of a subagent's transcript in its own window: its library session, else its native file read into memory.
pub fn detach(app: &mut App, reference: String) -> Task<Message> {
    let library = &app.services.library;
    let known = library.store().list().is_ok_and(|list| list.iter().any(|l| matches!(l, Listing::Session(info) if info.id == reference)));
    let dom = if known {
        library.load(&reference).map_err(|error| format!("Can't open the subagent's transcript: {error}"))
    } else if !PathBuf::from(&reference).is_file() {
        Err(format!("The subagent's session {reference} isn't on this machine"))
    } else {
        match app.live.active().and_then(|s| s.harness_id()).and_then(|h| app.services.harnesses.adapter(h)) {
            None => Err("The parent session's harness isn't supported here".to_owned()),
            Some(adapter) => {
                let sink = MemorySink::new();
                adapter.import(&PathBuf::from(&reference), &sink).map(|()| sink.dom()).map_err(|error| format!("Can't open the subagent's transcript: {error}"))
            }
        }
    };
    let dom = match dom {
        Ok(dom) => dom,
        Err(error) => {
            app.notify(error);
            return Task::none();
        }
    };
    let job = subagent(app, |n| n.str_attr(attr::SESSION) == Some(reference.as_str())).map(|n| job_label(n).to_owned());
    let title = job.or_else(|| SessionSummary::from_dom(&dom, false).map(|s| s.title)).unwrap_or_else(|| "Subagent transcript".to_owned());
    crate::shell::windows::detach_transcript(app, reference, title, dom)
}

/// The tab strip over the active conversation and the selected subagent tab, while any is open.
pub fn view_child_center(app: &App) -> Option<(Element<'_, Message>, Option<Element<'_, Message>>)> {
    let parent_id = app.live.active.as_ref()?.as_str();
    let parent = app.live.get(parent_id)?;
    let tabs = app.sessions.subagents.parents.get(parent_id).filter(|t| !t.tabs.is_empty())?;
    let title = app.shell.sidebar.session(parent_id).map_or("Conversation", |s| s.title.as_str());
    let select = |id: Option<String>| own(Msg::Select(id));
    let conversation = Tab { label: title, icon: Some(Icon::Bot), active: tabs.selected.is_none(), on: select(None), id: None, trailing: None };
    let children = tabs.tabs.iter().map(|c| {
        let close = button(tinted(Icon::X, T::Caption, Tone::Muted)).on_press(own(Msg::Close(c.id.clone()))).style(style::button(ButtonKind::Ghost)).padding(sp(Sp::Xs) / 2.0);
        Tab { label: c.tab_label.as_str(), icon: Some(Icon::Cpu), active: tabs.selected.as_deref() == Some(c.id.as_str()), on: select(Some(c.id.clone())), id: None, trailing: Some(close.into()) }
    });
    let thin = sp(Sp::Xs) / 2.0;
    let strip = scrollable(tab_strip(std::iter::once(conversation).chain(children)));
    let strip = strip.direction(scrollable::Direction::Horizontal(scrollable::Scrollbar::new().width(thin).scroller_width(thin))).style(style::scrollbar(true)).width(Fill);
    let strip: Element<'_, Message> = container(strip).style(style::container(Surface::Side)).padding([sp(Sp::Xs), sp(Sp::S)]).width(Fill).into();
    let body = selected(app, parent_id).map(|c| view_child(app, parent_id, parent, c));
    Some((strip, body))
}

fn view_child<'a>(app: &'a App, parent_id: &'a str, parent: &'a crate::live::Session, c: &'a Child) -> Element<'a, Message> {
    let messaging = messaging(app, parent_id).is_some();
    let can_message = messaging && c.addressable && !c.sending;
    let tone = match c.status {
        Some(JobStatus::Done) => Tone::Ok,
        Some(JobStatus::Error) => Tone::Danger,
        _ => Tone::Muted,
    };
    let syncing = (messaging && c.loading).then(|| label("Syncing…", T::Caption, Tone::Faint));
    let header = row![label(c.title.as_str(), T::Body, Tone::Normal), c.status.map(|s| badge(s.as_str(), tone)), space().width(Fill), syncing];
    let header = container(header.spacing(sp(Sp::S)).align_y(Alignment::Center)).padding([sp(Sp::Xs), sp(Sp::M)]).width(Fill);
    let note = |title: &'a str, body: String| -> Element<'a, Message> {
        container(card(column![label(title, T::Label, Tone::Normal), label(body, T::Caption, Tone::Muted)].spacing(sp(Sp::Xs)))).padding([sp(Sp::S), sp(Sp::M)]).width(Fill).into()
    };
    let explanation = if parent.harness.is_none() {
        Some(note("Parent session is not running", "This conversation isn't running, so its subagents can't be reached. Resume it to message live subagents.".to_owned()))
    } else if !messaging {
        let harness = app.services.harnesses.label(parent.harness_id().unwrap_or_default());
        Some(note("Subagent messaging not supported", format!("{harness} doesn't let Loa message its subagents. Use Transcript in the Agents tab to read a copy.")))
    } else {
        None
    };
    let error_box = |error: &'a str| container(label(error, T::Caption, Tone::Danger)).padding([sp(Sp::Xs), sp(Sp::S)]).style(style::container(Surface::ErrorBox)).width(Fill);
    let empty = |text: &'a str| -> Element<'a, Message> { container(label(text, T::Label, Tone::Muted)).center(Fill).into() };
    let transcript: Element<'a, Message> = match &c.dom {
        Some(dom) if dom.root().is_some_and(|root| dom.children(root.id).next().is_some()) => {
            let (p, id) = (parent_id.to_owned(), c.id.clone());
            c.chat.view(dom, move |m| own(Msg::Chat(p.clone(), id.clone(), m)), |_| space().into())
        }
        Some(_) if messaging => empty("No transcript messages yet"),
        None if messaging => empty(if c.loading { "Loading subagent transcript…" } else { "No transcript loaded" }),
        _ => space().height(Fill).into(),
    };
    let read_only = (messaging && !c.addressable && c.dom.is_some() && !c.loading).then(|| {
        let note = match c.status {
            Some(JobStatus::Done | JobStatus::Error | JobStatus::Cancelled) => format!("{} has finished, so OMP no longer accepts messages for it. Its conversation stays readable here.", c.id),
            _ => format!("{} isn't accepting messages right now. Its conversation stays readable here.", c.id),
        };
        label(note, T::Caption, Tone::Muted)
    });
    let placeholder = if c.sending { "Sending…" } else if c.addressable { "Message subagent…" } else { "Subagent is not accepting messages" };
    let send = (can_message && !c.draft.trim().is_empty()).then(|| own(Msg::Send(parent_id.to_owned(), c.id.clone())));
    let (p, id) = (parent_id.to_owned(), c.id.clone());
    let input = text_input(placeholder, &c.draft).size(ts(T::Body)).style(style::input).padding([sp(Sp::Xs), sp(Sp::S)]).width(Fill);
    let input = input.on_input_maybe(can_message.then_some(move |text| own(Msg::Draft(p.clone(), id.clone(), text)))).on_submit_maybe(send.clone());
    let composer = column![c.send_error.as_deref().map(error_box), read_only, row![input, text_button(if c.sending { "Sending…" } else { "Send" }, ButtonKind::Primary, send)].spacing(sp(Sp::S)).align_y(Alignment::Center)];
    let composer = messaging.then(|| container(composer.spacing(sp(Sp::Xs))).padding([sp(Sp::S), sp(Sp::M)]).width(Fill));
    let line = || rule::horizontal(1).style(style::rule);
    column![header, line(), explanation, c.fetch_error.as_deref().map(error_box), container(transcript).width(Fill).height(Fill), line(), composer].height(Fill).into()
}
