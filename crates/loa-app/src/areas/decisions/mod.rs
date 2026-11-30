//! Decision cards of every open session, drawn inline in the transcript and answered through the session's harness (or the sessions area, for plan reviews the app raised itself), with waiting badges, background notifications and unattended timeouts.

use std::collections::HashMap;
use std::time::Duration;

use iced::widget::{column, container, scrollable};
use iced::{Element, Fill, Subscription, Task, Theme, event, keyboard, time, window};
use loa_bus::SessionId;
use loa_contracts::harness::Answer;
use loa_core::{ElementKind, NodeId, Op};

use crate::adapters::notifier::DesktopNotifier;
use crate::area::{Area, AreaCommand, Ctx, Listed, Request, perform};
use crate::kit::style::{ButtonKind, Tone};
use crate::kit::theme::{LayoutRole, SpaceRole, TextRole, sp, width};
use crate::kit::widgets::{card, label, section_header, text_button};
use crate::runtime::session::SessionEvent;
use crate::session::decisions::{self as cards, Expired, Intent, Shortcut, TIMEOUT_BY, Tracker, Unattended, Viewer, shortcut, unattended};

/// How often pending unattended timeouts are checked.
const TICK: Duration = Duration::from_millis(500);

#[derive(Clone, Debug)]
pub enum Message {
    /// A card message of one session.
    Card(String, cards::Message),
    /// Number key, Enter or Esc for the active session's focused card.
    Shortcut(Shortcut),
    /// The app window gained (`true`) or lost focus.
    Focused(bool),
    /// Check unattended timeouts at this unix ms.
    Tick(i64),
    Notified(Result<(), String>),
    Settings(unattended::Message),
    /// The harness took (or refused) an answer.
    Answered { session: String, decision: NodeId, result: Result<(), String> },
    /// An answer given elsewhere (a peer with drive access), routed like a card's own.
    Answer { session: String, decision: NodeId, answer: Answer },
    /// A peer's session this node may only watch (`true`) or also drive.
    ViewOnly(String, bool),
    CloseSettings,
}

pub struct State {
    /// Who answers here: the local node.
    local: String,
    local_name: Option<String>,
    theme: Theme,
    sessions: HashMap<String, cards::State>,
    active: Option<String>,
    tracker: Tracker,
    notifier: DesktopNotifier,
    /// A failed system notification was reported; later ones stay quiet.
    notify_failed: bool,
}

impl State {
    pub(crate) fn set_theme(&mut self, theme: &Theme) {
        self.theme = theme.clone();
        self.sessions.values_mut().for_each(|s| s.set_theme(theme));
    }

    /// The inline card of `decision` in `session`, for the transcript slot it sits in.
    pub fn card(&self, session: &str, decision: NodeId) -> Option<Element<'_, Message>> {
        let owned = session.to_owned();
        Some(self.sessions.get(session)?.view_card(decision)?.map(move |m| Message::Card(owned.clone(), m)))
    }

    /// The card of the active session that takes keyboard shortcuts, if any.
    pub fn focused(&self) -> Option<NodeId> {
        self.sessions.get(self.active.as_deref()?)?.focused()
    }

    /// The message that dismisses the focused card (Esc).
    pub fn dismiss() -> Message {
        Message::Shortcut(Shortcut::Dismiss)
    }

    fn state(&mut self, session: &str) -> &mut cards::State {
        let (local, theme, name) = (&self.local, &self.theme, &self.local_name);
        self.sessions.entry(session.to_owned()).or_insert_with(|| {
            let mut state = cards::State::new(Viewer { by: local.clone(), view_only: false }, theme);
            state.set_local_name(name.clone());
            state
        })
    }

    /// Brings the cards, badges and timeouts of `session` in line with its DOM; notifies of new waiting cards while the window is in the background.
    fn sync(&mut self, session: &SessionId, ctx: &Ctx) -> Task<Message> {
        let Some(open) = ctx.runtime.sessions().get(session.as_str()) else { return Task::none() };
        let theme = ctx.shell.theme();
        if theme != self.theme {
            self.set_theme(&theme);
        }
        self.state(session.as_str()).sync(open.dom());
        let notices = self.tracker.observe(open.dom(), loa_util::time::now_ms());
        Task::batch(notices.iter().map(|n| Task::perform(self.notifier.notify(n), |result| Message::Notified(result.map_err(|e| e.msg)))))
    }

    fn answer_failed(&mut self, session: &str, decision: NodeId) {
        if let Some(state) = self.sessions.get_mut(session) {
            state.answer_failed(decision);
        }
    }

    fn answer(&mut self, session: String, decision: NodeId, answer: Answer, ctx: &mut Ctx) -> Task<Message> {
        let Some(open) = ctx.runtime.sessions().get(&session) else {
            self.answer_failed(&session, decision);
            return Task::none();
        };
        // Remote host approvals and host key questions belong to the tools area's `remote` server.
        if crate::areas::tools::is_remote_decision(open.dom(), decision) {
            let answer = crate::areas::tools::Message::AnswerDecision { session: open.id().clone(), decision, answer };
            ctx.request(Request::Forward(Box::new(crate::app::Message::area(answer))));
            return Task::none();
        }
        if loa_session::plan::is_app_plan(open.dom(), decision) {
            let answer = crate::areas::sessions::Message::AnswerPlan { session: open.id().clone(), decision, answer };
            ctx.request(Request::Forward(Box::new(crate::app::Message::area(answer))));
            return Task::none();
        }
        let Some(harness) = open.harness().cloned() else {
            self.answer_failed(&session, decision);
            // A timeout in a session nobody runs isn't worth a notice.
            if answer.by != TIMEOUT_BY {
                ctx.notify("This session's harness isn't running; send a prompt to resume it, then answer");
            }
            return Task::none();
        };
        perform(async move { harness.answer(decision, answer).await }, move |result| Message::Answered { session, decision, result })
    }

    fn card_message(&mut self, session: String, message: cards::Message, ctx: &mut Ctx) -> Task<Message> {
        let Some(state) = self.sessions.get_mut(&session) else { return Task::none() };
        match state.update(message).1 {
            Some(Intent::Answer { decision, answer }) => self.answer(session, decision, answer, ctx),
            Some(Intent::OpenLink(url)) => {
                if let Err(error) = ctx.backends.opener.open_url(&url) {
                    ctx.notify(error.to_string());
                }
                Task::none()
            }
            None => Task::none(),
        }
    }

    fn set_unattended(&mut self, enabled: bool, ctx: &mut Ctx) -> Task<Message> {
        self.update(Message::Settings(unattended::Message::Enabled(enabled)), ctx)
    }
}

impl Area for State {
    const ID: &'static str = "decisions";
    const COMMANDS: &'static [AreaCommand<Self>] = &[
        AreaCommand::<Self>::new("decisions.settings", "Unattended prompt settings", "Settings", |_, _, ctx| {
            ctx.show_screen(Self::ID);
            Task::none()
        }),
        AreaCommand::<Self>::new("decisions.unattended.on", "", "Settings", |state, _, ctx| state.set_unattended(true, ctx))
            .listed(Listed::When(|state, _| (!state.tracker.policy.enabled()).then_some("Unattended prompts: deny approvals and reject plans after 5 min"))),
        AreaCommand::<Self>::new("decisions.unattended.off", "", "Settings", |state, _, ctx| state.set_unattended(false, ctx))
            .listed(Listed::When(|state, _| state.tracker.policy.enabled().then_some("Unattended prompts: wait for someone"))),
    ];

    type Message = Message;

    fn new(ctx: &mut Ctx) -> (Self, Task<Message>) {
        let mut tracker = Tracker::default();
        tracker.policy = Unattended(ctx.read_config("unattended prompt settings").unwrap_or_default().unattended);
        let state = Self {
            local: ctx.services.node.key.clone(),
            local_name: Some(ctx.services.node.label.clone()),
            theme: ctx.shell.theme(),
            sessions: HashMap::new(),
            active: None,
            tracker,
            notifier: DesktopNotifier::new("loa"),
            notify_failed: false,
        };
        (state, Task::none())
    }

    fn update(&mut self, message: Message, ctx: &mut Ctx) -> Task<Message> {
        match message {
            // Keys answer the active session's card only while it shows; Esc closes a screen over it first.
            Message::Shortcut(shortcut) if ctx.screen().is_some() => {
                if shortcut == Shortcut::Dismiss {
                    ctx.close_screen();
                }
                Task::none()
            }
            Message::Shortcut(key) => match self.active.clone() {
                Some(session) => self.card_message(session, cards::Message::Shortcut(key), ctx),
                None => Task::none(),
            },
            Message::Card(session, message) => self.card_message(session, message, ctx),
            Message::Focused(focused) => {
                self.tracker.background = !focused;
                Task::none()
            }
            Message::Tick(now) => {
                let expired = self.tracker.tick(now);
                let tasks: Vec<_> = expired.into_iter().map(|Expired { session, decision, answer }| {
                        if let Some(state) = self.sessions.get_mut(&session) {
                            state.answering(decision);
                        }
                        self.answer(session, decision, answer, ctx)
                    }).collect();
                Task::batch(tasks)
            }
            Message::Notified(result) => {
                if let Err(error) = result
                    && !self.notify_failed
                {
                    self.notify_failed = true;
                    ctx.notify(format!("System notifications are unavailable: {error}"));
                }
                Task::none()
            }
            Message::Settings(edit) => {
                let mut policy = self.tracker.policy.clone();
                policy.update(edit);
                if policy != self.tracker.policy {
                    self.tracker.policy = policy.clone();
                    ctx.edit_config("unattended prompt settings", |config| config.unattended = policy.0);
                }
                Task::none()
            }
            Message::Answered { session, decision, result } => {
                if let Err(error) = result {
                    self.answer_failed(&session, decision);
                    ctx.notify(format!("The answer wasn't taken: {error}"));
                }
                Task::none()
            }
            Message::Answer { session, decision, answer } => self.answer(session, decision, answer, ctx),
            Message::ViewOnly(session, view_only) => {
                let viewer = Viewer { by: self.local.clone(), view_only };
                self.state(&session).set_viewer(viewer);
                Task::none()
            }
            Message::CloseSettings => {
                ctx.close_screen();
                Task::none()
            }
        }
    }

    fn view_screen<'a>(&'a self, _ctx: &'a Ctx) -> Option<Element<'a, Message>> {
        let waiting = match self.tracker.total() {
            0 => "No prompt is waiting.".to_owned(),
            1 => "1 prompt is waiting.".to_owned(),
            n => format!("{n} prompts are waiting."),
        };
        let header = section_header("Unattended prompts", [text_button("Done", ButtonKind::Secondary, Some(Message::CloseSettings))]);
        let settings = cards::settings::view(&self.tracker.policy).map(Message::Settings);
        let body = column![header, card(settings).width(Fill), label(waiting, TextRole::Caption, Tone::Muted)];
        let body = body.spacing(sp(SpaceRole::L)).max_width(width(LayoutRole::ContentWidth));
        Some(scrollable(container(body).center_x(Fill).padding(sp(SpaceRole::Xl))).height(Fill).into())
    }

    fn on_session_event(&mut self, event: &SessionEvent, ctx: &mut Ctx) -> Task<Message> {
        match event {
            SessionEvent::Activated(id) => {
                self.active = id.as_ref().map(ToString::to_string);
                id.as_ref().map_or_else(Task::none, |id| self.sync(id, ctx))
            }
            SessionEvent::Loaded(id) => self.sync(id, ctx),
            SessionEvent::Patch(id, patch) => {
                let touches_decision = match &patch.op {
                    Op::Insert { kind, .. } => *kind == ElementKind::Decision,
                    Op::Set { .. } => ctx.runtime.sessions().get(id.as_str()).and_then(|s| s.dom().get(patch.node)).is_some_and(|node| node.kind == ElementKind::Decision),
                    Op::Remove => true,
                    Op::Append { .. } => false,
                };
                if touches_decision { self.sync(id, ctx) } else { Task::none() }
            }
            SessionEvent::Closed(id) => {
                self.sessions.remove(id.as_str());
                self.tracker.forget(id.as_str());
                if self.active.as_deref() == Some(id.as_str()) {
                    self.active = None;
                }
                Task::none()
            }
            _ => Task::none(),
        }
    }

    /// Window focus always; number keys and Enter while the active session has a card to answer (Esc is left to the app, which closes screens first); a clock while a timeout is pending.
    fn subscription(&self) -> Subscription<Message> {
        let focus = event::listen_with(|event, _, _| match event {
            iced::Event::Window(window::Event::Focused) => Some(Message::Focused(true)),
            iced::Event::Window(window::Event::Unfocused) => Some(Message::Focused(false)),
            _ => None,
        });
        let keys = match self.focused() {
            Some(_) => keyboard::listen().filter_map(|e| shortcut(&e).filter(|k| *k != Shortcut::Dismiss).map(Message::Shortcut)),
            None => Subscription::none(),
        };
        let clock = match self.tracker.next_deadline() {
            Some(_) => time::every(TICK).map(|_| Message::Tick(loa_util::time::now_ms())),
            None => Subscription::none(),
        };
        Subscription::batch([focus, keys, clock])
    }
}
