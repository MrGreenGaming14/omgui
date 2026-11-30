//! Subagent tabs over a parent conversation: live transcript polling and messaging.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use iced::widget::{button, column, container, row, rule, scrollable, space, text_input};
use iced::{Alignment, Element, Fill, Task, Theme};
use loa_bus::Listing;
use loa_contracts::harness::{Feature, HarnessSession, SubagentTranscript};
use loa_contracts::session::SessionSummary;
use loa_core::{Dom, ElementKind, JobKind, JobStatus, MemorySink, NodeId, attr};
use loa_util::error::{Errc, Error};

use super::{Message, State, capabilities};
use crate::area::{Ctx, Request};
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{SpaceRole as Sp, TextRole as T, sp, text_size as ts};
use crate::kit::widgets::{Tab, badge, card, label, tab_strip, text_button};
use crate::runtime::session::Session;
use crate::session::transcript as chat;

#[derive(Clone, Debug)]
pub enum SubagentMsg {
    Select(Option<String>),
    Close(String),
    Chat(String, String, chat::Message),
    Draft(String, String, String),
    Send(String, String),
    /// A transcript read finished; `generation` names the tab that asked.
    Loaded { parent: String, child: String, generation: u64, result: Result<SubagentTranscript, String> },
    /// A message was delivered or refused; `generation` names the tab that sent it.
    Sent { parent: String, child: String, generation: u64, text: String, result: Result<(), Error> },
}

/// One open subagent tab of a parent conversation.
pub(crate) struct ChildTab {
    id: String,
    /// Tells this tab from a closed one of the same subagent, so its late results are dropped.
    generation: u64,
    title: String,
    tab_label: String,
    status: Option<JobStatus>,
    dom: Option<Dom>,
    transcript: chat::State,
    addressable: bool,
    /// A send result arrived while a read was in flight, so that read's `addressable` is stale.
    addressable_stale: bool,
    loading: bool,
    refetch: bool,
    fetch_error: Option<String>,
    draft: String,
    sending: bool,
    send_error: Option<String>,
}

impl ChildTab {
    fn set_title(&mut self, title: String) {
        self.tab_label = format!("{title} · {}", self.id);
        self.title = title;
    }

    /// Whether the subagent may still take messages: the harness said so, or its job still runs.
    fn live(&self) -> bool { self.addressable || self.status == Some(JobStatus::Running) }
}

/// The open tabs of one parent session and the selected one (`None`: the conversation).
#[derive(Default)]
pub(crate) struct ParentTabs {
    tabs: Vec<ChildTab>,
    selected: Option<String>,
}

/// Subagent tabs keyed by parent session id.
#[derive(Default)]
pub(crate) struct SubagentTabs {
    parents: HashMap<String, ParentTabs>,
    next_generation: u64,
}

impl SubagentTabs {
    fn child(&mut self, parent: &str, child: &str) -> Option<&mut ChildTab> {
        self.parents.get_mut(parent)?.tabs.iter_mut().find(|tab| tab.id == child)
    }

    /// The tab of `child` under `parent`, if it is still the tab of `generation`.
    fn current(&mut self, parent: &str, child: &str, generation: u64) -> Option<&mut ChildTab> {
        self.child(parent, child).filter(|tab| tab.generation == generation)
    }

    fn selected(&self, parent: &str) -> Option<&ChildTab> {
        let tabs = self.parents.get(parent)?;
        tabs.tabs.iter().find(|tab| Some(&tab.id) == tabs.selected.as_ref())
    }

    pub(crate) fn remove_parent(&mut self, parent: &str) { self.parents.remove(parent); }
}

impl State {
    pub(crate) fn set_theme(&mut self, theme: &Theme) {
        self.subagents.parents.values_mut().flat_map(|p| &mut p.tabs).for_each(|tab| tab.transcript.set_theme(theme));
    }

    /// The harness of session `parent` when it can message its subagents.
    fn messaging(ctx: &Ctx, parent: &str) -> Option<Arc<dyn HarnessSession>> {
        ctx.runtime.sessions().get(parent)?.harness().filter(|h| capabilities(ctx, h.harness()).has(Feature::SubagentMessages)).cloned()
    }

    pub(super) fn sync_active_parent(&mut self, ctx: &Ctx) {
        self.active_parent = ctx.runtime.sessions().active_id().map(ToString::to_string);
        self.active_subagent_messages = self.active_parent.as_deref().is_some_and(|parent| Self::messaging(ctx, parent).is_some());
    }

    /// The selected tab of the active session is live, so worth polling.
    pub(super) fn should_poll_subagent(&self) -> bool {
        self.active_subagent_messages && self.active_parent.as_deref().and_then(|p| self.subagents.selected(p)).is_some_and(ChildTab::live)
    }

    /// Reads the active session's selected tab again when it is live, or (unless `poll`) not read yet.
    pub(super) fn refresh_selected(&mut self, ctx: &Ctx, poll: bool) -> Task<Message> {
        let Some(parent) = ctx.runtime.sessions().active_id().map(ToString::to_string) else { return Task::none() };
        let due = self.subagents.selected(&parent).filter(|tab| tab.live() || (!poll && tab.dom.is_none())).map(|tab| tab.id.clone());
        due.map_or_else(Task::none, |child| self.fetch(ctx, &parent, &child))
    }

    pub(super) fn open_child(&mut self, ctx: &Ctx, child: String) -> Task<Message> {
        let Some(parent) = ctx.runtime.sessions().active_id().map(ToString::to_string) else { return Task::none() };
        let job = self.agents.jobs().find(|job| job.id() == Some(child.as_str()));
        let (title, status) = job.map_or_else(|| (child.clone(), None), |job| (job.label().to_owned(), Some(job.status())));
        let theme = ctx.shell.theme();
        let tabs = self.subagents.parents.entry(parent.clone()).or_default();
        match tabs.tabs.iter_mut().find(|tab| tab.id == child) {
            Some(tab) => {
                tab.set_title(title);
                tab.status = status.or(tab.status);
            }
            None => {
                self.subagents.next_generation += 1;
                let mut transcript = chat::State::new(&theme);
                transcript.set_read_only(true);
                let mut tab = ChildTab {
                    id: child.clone(), generation: self.subagents.next_generation, title: String::new(), tab_label: String::new(), status, dom: None, transcript,
                    addressable: false, addressable_stale: false, loading: false, refetch: false, fetch_error: None, draft: String::new(), sending: false, send_error: None,
                };
                tab.set_title(title);
                tabs.tabs.push(tab);
            }
        }
        tabs.selected = Some(child.clone());
        self.fetch(ctx, &parent, &child)
    }

    fn fetch(&mut self, ctx: &Ctx, parent: &str, child: &str) -> Task<Message> {
        let Some(harness) = Self::messaging(ctx, parent) else { return Task::none() };
        let Some(tab) = self.subagents.child(parent, child) else { return Task::none() };
        if tab.loading {
            tab.refetch = true;
            return Task::none();
        }
        (tab.loading, tab.refetch) = (true, false);
        let (generation, parent, child) = (tab.generation, parent.to_owned(), child.to_owned());
        let id = child.clone();
        Task::perform(async move { harness.subagent_transcript(&id).await.map_err(|e| e.msg) }, move |result| {
            Message::Subagent(SubagentMsg::Loaded { parent, child, generation, result })
        })
    }

    pub(super) fn update_subagent(&mut self, ctx: &mut Ctx, message: SubagentMsg) -> Task<Message> {
        match message {
            SubagentMsg::Select(child) => {
                let Some(parent) = ctx.runtime.sessions().active_id().map(ToString::to_string) else { return Task::none() };
                let Some(tabs) = self.subagents.parents.get_mut(&parent) else { return Task::none() };
                tabs.selected = child.filter(|id| tabs.tabs.iter().any(|tab| tab.id == *id));
                let due = self.subagents.selected(&parent).filter(|tab| tab.dom.is_none() || tab.live()).map(|tab| tab.id.clone());
                due.map_or_else(Task::none, |child| self.fetch(ctx, &parent, &child))
            }
            SubagentMsg::Close(child) => {
                let parent = ctx.runtime.sessions().active_id().map(ToString::to_string);
                if let Some(tabs) = parent.and_then(|parent| self.subagents.parents.get_mut(&parent)) {
                    tabs.tabs.retain(|tab| tab.id != child);
                    if tabs.selected.as_deref() == Some(child.as_str()) {
                        tabs.selected = None;
                    }
                }
                Task::none()
            }
            SubagentMsg::Chat(parent, child, message) => {
                let Some(tab) = self.subagents.child(&parent, &child) else { return Task::none() };
                let (task, event) = tab.transcript.update(message);
                if let Some(chat::Intent::OpenLink(link)) = event {
                    self.open_link(ctx, &link);
                }
                task.map(move |message| Message::Subagent(SubagentMsg::Chat(parent.clone(), child.clone(), message)))
            }
            SubagentMsg::Draft(parent, child, text) => {
                if Self::messaging(ctx, &parent).is_some()
                    && let Some(tab) = self.subagents.child(&parent, &child).filter(|tab| tab.addressable && !tab.sending)
                {
                    tab.draft = text;
                }
                Task::none()
            }
            SubagentMsg::Send(parent, child) => {
                let Some(harness) = Self::messaging(ctx, &parent) else { return Task::none() };
                let Some(tab) = self.subagents.child(&parent, &child).filter(|tab| tab.addressable && !tab.sending && !tab.draft.trim().is_empty()) else { return Task::none() };
                let text = std::mem::take(&mut tab.draft);
                (tab.sending, tab.send_error) = (true, None);
                let (generation, sent, id) = (tab.generation, text.clone(), child.clone());
                Task::perform(async move { harness.message_subagent(&id, text).await }, move |result| {
                    Message::Subagent(SubagentMsg::Sent { parent, child, generation, text: sent, result })
                })
            }
            SubagentMsg::Loaded { parent, child, generation, result } => {
                let Some(tab) = self.subagents.current(&parent, &child, generation) else { return Task::none() };
                tab.loading = false;
                match result {
                    Ok(transcript) => {
                        tab.fetch_error = None;
                        if !std::mem::take(&mut tab.addressable_stale) {
                            tab.addressable = transcript.addressable;
                        }
                        if tab.dom.as_ref() != Some(&transcript.dom) {
                            tab.transcript.load(&transcript.dom);
                            tab.dom = Some(transcript.dom);
                        }
                    }
                    Err(error) => tab.fetch_error = Some(error),
                }
                if std::mem::take(&mut tab.refetch) { self.fetch(ctx, &parent, &child) } else { Task::none() }
            }
            SubagentMsg::Sent { parent, child, generation, text, result } => {
                let Some(tab) = self.subagents.current(&parent, &child, generation) else { return Task::none() };
                (tab.sending, tab.addressable_stale) = (false, tab.loading);
                tab.send_error = result.err().map(|error| {
                    tab.draft = if tab.draft.trim().is_empty() { text } else { format!("{text}\n{}", tab.draft) };
                    // A closed subagent no longer takes messages.
                    if error.code == Errc::Closed {
                        tab.addressable = false;
                    }
                    error.msg
                });
                // Shows the delivered message, or the final state of a subagent that stopped taking them.
                self.fetch(ctx, &parent, &child)
            }
        }
    }

    /// Opens a read-only copy of a subagent's transcript in its own window: its library session when it has one, else its native session file read into memory.
    pub(super) fn detach_child_transcript(&mut self, ctx: &mut Ctx, reference: String) {
        let library = ctx.runtime.library();
        let known = library.store().list().is_ok_and(|list| list.iter().any(|l| matches!(l, Listing::Session(info) if info.id == reference)));
        let dom = if known {
            match library.load(&reference) {
                Ok(dom) => dom,
                Err(error) => return ctx.notify(format!("Can't open the subagent's transcript: {error}")),
            }
        } else {
            let path = PathBuf::from(&reference);
            if !path.is_file() {
                return ctx.notify(format!("The subagent's session {reference} isn't on this machine"));
            }
            let adapter = ctx.runtime.sessions().active().and_then(Session::harness_id).and_then(|harness| ctx.runtime.harnesses().adapter(harness));
            let Some(adapter) = adapter else { return ctx.notify("The parent session's harness isn't supported here") };
            let sink = MemorySink::new();
            if let Err(error) = adapter.import(&path, &sink) {
                return ctx.notify(format!("Can't open the subagent's transcript: {error}"));
            }
            sink.dom()
        };
        let job = self.agents.jobs().find(|job| job.session() == Some(reference.as_str())).map(|job| job.label().to_owned());
        let title = job.or_else(|| SessionSummary::from_dom(&dom, false).map(|summary| summary.title)).unwrap_or_else(|| "Subagent transcript".to_owned());
        ctx.request(Request::DetachTranscript { key: reference, title, dom });
    }

    /// Follows a subagent `<job>`'s title and status in its open tab; reads it again once it ends.
    pub(super) fn on_job_patch(&mut self, ctx: &Ctx, session: &str, node: NodeId) -> Task<Message> {
        let Some(node) = ctx.runtime.sessions().get(session).and_then(|s| s.dom().get(node)) else { return Task::none() };
        if node.kind != ElementKind::Job || node.str_attr(attr::KIND).and_then(JobKind::parse) != Some(JobKind::Subagent) {
            return Task::none();
        }
        let Some(child) = node.str_attr(attr::ID).filter(|id| !id.is_empty()) else { return Task::none() };
        let status = node.str_attr(attr::STATUS).and_then(JobStatus::parse).unwrap_or(JobStatus::Running);
        let title = node.str_attr(attr::TITLE).or_else(|| node.str_attr(attr::AGENT)).filter(|t| !t.is_empty()).map(str::to_owned);
        let Some(tab) = self.subagents.child(session, child) else { return Task::none() };
        if let Some(title) = title {
            tab.set_title(title);
        }
        let ended = |status: Option<JobStatus>| matches!(status, Some(JobStatus::Done | JobStatus::Error | JobStatus::Cancelled));
        let just_ended = !ended(tab.status) && ended(Some(status));
        tab.status = Some(status);
        if just_ended { self.fetch(ctx, session, child) } else { Task::none() }
    }

    /// The tab strip over the active conversation and the selected subagent tab, while any is open.
    pub(crate) fn view_child_center<'a>(&'a self, ctx: &'a Ctx) -> Option<(Element<'a, Message>, Option<Element<'a, Message>>)> {
        let parent = ctx.runtime.sessions().active()?;
        let tabs = self.subagents.parents.get(parent.id().as_str()).filter(|tabs| !tabs.tabs.is_empty())?;
        let title = parent.summary().map_or("Conversation", |summary| summary.title.as_str());
        let select = |child: Option<String>| Message::Subagent(SubagentMsg::Select(child));
        let conversation = Tab { label: title, icon: Some(Icon::Bot), active: tabs.selected.is_none(), on: select(None), id: None, trailing: None };
        let children = tabs.tabs.iter().map(|child| {
            let close = button(tinted(Icon::X, T::Caption, Tone::Muted)).on_press(Message::Subagent(SubagentMsg::Close(child.id.clone())));
            let close = close.style(style::button(ButtonKind::Ghost)).padding(sp(Sp::Xs) / 2.0);
            let active = tabs.selected.as_deref() == Some(child.id.as_str());
            Tab { label: child.tab_label.as_str(), icon: Some(Icon::Cpu), active, on: select(Some(child.id.clone())), id: None, trailing: Some(close.into()) }
        });
        let thin = sp(Sp::Xs) / 2.0;
        let strip = scrollable(tab_strip(std::iter::once(conversation).chain(children)));
        let strip = strip.direction(scrollable::Direction::Horizontal(scrollable::Scrollbar::new().width(thin).scroller_width(thin))).style(style::scrollbar(true)).width(Fill);
        let strip: Element<'a, Message> = container(strip).style(style::container(Surface::Side)).padding([sp(Sp::Xs), sp(Sp::S)]).width(Fill).into();
        let body = self.subagents.selected(parent.id().as_str()).map(|child| self.view_child(ctx, parent, child));
        Some((strip, body))
    }

    fn view_child<'a>(&'a self, ctx: &'a Ctx, parent: &'a Session, child: &'a ChildTab) -> Element<'a, Message> {
        let parent_id = parent.id().as_str();
        let running = parent.harness().is_some();
        let messaging = Self::messaging(ctx, parent_id).is_some();
        let can_message = messaging && child.addressable && !child.sending;
        let tone = match child.status {
            Some(JobStatus::Done) => Tone::Ok,
            Some(JobStatus::Error) => Tone::Danger,
            _ => Tone::Muted,
        };
        let syncing = (messaging && child.loading).then(|| label("Syncing…", T::Caption, Tone::Faint));
        let header = row![label(child.title.as_str(), T::Body, Tone::Normal), child.status.map(|s| badge(s.as_str(), tone)), space().width(Fill), syncing];
        let header = container(header.spacing(sp(Sp::S)).align_y(Alignment::Center)).padding([sp(Sp::Xs), sp(Sp::M)]).width(Fill);
        let note = |title: &'a str, body: String| -> Element<'a, Message> {
            let body = column![label(title, T::Label, Tone::Normal), label(body, T::Caption, Tone::Muted)].spacing(sp(Sp::Xs));
            container(card(body)).padding([sp(Sp::S), sp(Sp::M)]).width(Fill).into()
        };
        let explanation = if !running {
            Some(note("Parent session is not running", "This conversation isn't running, so its subagents can't be reached. Resume it to message live subagents.".to_owned()))
        } else if !messaging {
            let harness = ctx.runtime.harnesses().label(parent.harness_id().unwrap_or_default());
            Some(note("Subagent messaging not supported", format!("{harness} doesn't let Loa message its subagents. Use Transcript in the Agents tab to read a copy.")))
        } else {
            None
        };
        let error_box = |error: &'a str| container(label(error, T::Caption, Tone::Danger)).padding([sp(Sp::Xs), sp(Sp::S)]).style(style::container(Surface::ErrorBox)).width(Fill);
        let empty = |text: &'a str| -> Element<'a, Message> { container(label(text, T::Label, Tone::Muted)).center(Fill).into() };
        let transcript: Element<'a, Message> = match &child.dom {
            Some(dom) if dom.root().is_some_and(|root| dom.children(root.id).next().is_some()) => {
                let (p, c) = (parent_id.to_owned(), child.id.clone());
                child.transcript.view(dom, move |message| Message::Subagent(SubagentMsg::Chat(p.clone(), c.clone(), message)), |_| space().into())
            }
            Some(_) if messaging => empty("No transcript messages yet"),
            None if messaging => empty(if child.loading { "Loading subagent transcript…" } else { "No transcript loaded" }),
            _ => space().height(Fill).into(),
        };
        let read_only = (messaging && !child.addressable && child.dom.is_some() && !child.loading).then(|| {
            let note = match child.status {
                Some(JobStatus::Done | JobStatus::Error | JobStatus::Cancelled) => format!("{} has finished, so OMP no longer accepts messages for it. Its conversation stays readable here.", child.id),
                _ => format!("{} isn't accepting messages right now. Its conversation stays readable here.", child.id),
            };
            label(note, T::Caption, Tone::Muted)
        });
        let placeholder = if child.sending { "Sending…" } else if child.addressable { "Message subagent…" } else { "Subagent is not accepting messages" };
        let send = (can_message && !child.draft.trim().is_empty()).then(|| Message::Subagent(SubagentMsg::Send(parent_id.to_owned(), child.id.clone())));
        let (p, c) = (parent_id.to_owned(), child.id.clone());
        let input = text_input(placeholder, &child.draft).size(ts(T::Body)).style(style::input).padding([sp(Sp::Xs), sp(Sp::S)]).width(Fill);
        let input = input.on_input_maybe(can_message.then_some(move |text| Message::Subagent(SubagentMsg::Draft(p.clone(), c.clone(), text)))).on_submit_maybe(send.clone());
        let button = text_button(if child.sending { "Sending…" } else { "Send" }, ButtonKind::Primary, send);
        let composer = column![child.send_error.as_deref().map(error_box), read_only, row![input, button].spacing(sp(Sp::S)).align_y(Alignment::Center)].spacing(sp(Sp::Xs));
        let composer = messaging.then(|| container(composer).padding([sp(Sp::S), sp(Sp::M)]).width(Fill));
        let transcript = container(transcript).width(Fill).height(Fill);
        column![header, rule::horizontal(1).style(style::rule), explanation, child.fetch_error.as_deref().map(error_box), transcript, rule::horizontal(1).style(style::rule), composer].height(Fill).into()
    }
}
