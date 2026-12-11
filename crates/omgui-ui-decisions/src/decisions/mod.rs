mod card;

use omgui_session::decision::{self, Decision};

use omgui_ui_session::sessions::StateAccess as _;
use std::collections::BTreeMap;
use std::fmt;

use iced::alignment::Vertical;
use iced::widget::{column, container, markdown, row, space, text_editor};
use iced::{Element, Fill, Length, Subscription, Task, keyboard};
use omgui_bus::SessionId;
use omgui_contracts_harness::Answer;
use omgui_app::decision::Secs;
use omgui_core::{DecisionKind, ElementKind, NodeId, Op, answer};
use omgui_settings::app::{DecisionDefault, UnattendedSettings};

use omgui_ui_core::app::{App, Message};
use omgui_ui_core::commands::Command;
use omgui_ui_kit::style::{self as kit, ButtonKind, Tone};
use omgui_ui_kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, sp, tokens, width};
use omgui_ui_kit::widgets::{card as panel, input, label, plain, scrollable, section_header, select, text_button, toggler};
use omgui_ui_session::sessions::{Change, Session};
use card::{Card, Cx};

const TIMEOUTS: [u64; 6] = [30, 60, 120, 300, 900, 1800];
const KINDS: [DecisionKind; 4] = [DecisionKind::Approval, DecisionKind::Question, DecisionKind::Plan, DecisionKind::Form];
#[doc(hidden)]
pub const WHAT: &str = "unattended prompt settings";

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Shortcut { Pick(usize), Confirm, Dismiss }

#[derive(Clone, Debug, PartialEq)]
pub enum FieldInput { Text(String), Bool(bool), Choice(usize), Toggle(usize) }

#[derive(Clone, Debug)]
pub enum CardMsg {
    Choose(NodeId, usize), Submit(NodeId), Skip(NodeId), Text(NodeId, String), SubmitText(NodeId), EditPlan(NodeId, text_editor::Action),
    CancelEdit(NodeId), Field(NodeId, usize, FieldInput), Shortcut(Shortcut), Link(markdown::Uri), ToggleDiff(NodeId),
}

#[derive(Clone, Debug)]
pub enum Msg {
    Card(String, CardMsg),
    Notified(Result<(), String>),
    #[cfg(windows)]
    OpenNotification(SessionId),
    Enabled(bool),
    Default(DecisionKind, Option<String>),
    Timeout(DecisionKind, Secs),
    Answered { session: String, decision: NodeId, result: Result<(), String> },
    Key(Shortcut),
    Close,
}

impl omgui_ui_core::app::FeatureMsg for Msg {
    fn update(self, app: &mut omgui_ui_core::app::App) -> iced::Task<omgui_ui_core::app::Message> { update(app, self) }
}


#[derive(Default)]
pub struct Cards { cards: BTreeMap<NodeId, Card> }

fn cards(session: &Session) -> Option<&Cards> { session.cards.get() }

impl Cards {
    fn focused(&self, view_only: bool) -> Option<&Card> { if view_only { None } else { self.cards.values().find(|c| c.open()) } }
}

#[derive(Default)]
pub struct State {
    pub policy: UnattendedSettings,
    notify_failed: bool,
}

/// Reaches this feature's state in [`App`](omgui_ui_core::app::App).
pub trait StateAccess {
    fn decisions(&self) -> &State;
    fn decisions_mut(&mut self) -> &mut State;
}

impl StateAccess for omgui_ui_core::app::App {
    fn decisions(&self) -> &State { self.state() }
    fn decisions_mut(&mut self) -> &mut State { self.state_mut() }
}


pub const COMMANDS: &[Command] = &[
    Command::new("decisions.settings", "Unattended prompt settings", "Settings", |app, _| omgui_ui_core::shell::show_screen(app, "decisions")),
    Command::new("decisions.unattended.on", "", "Settings", |app, _| update(app, Msg::Enabled(true)))
        .each(|app| if enabled(&app.decisions().policy) { vec![] } else { vec![(String::new(), "Unattended prompts: deny approvals and reject plans after 5 min".to_owned())] }),
    Command::new("decisions.unattended.off", "", "Settings", |app, _| update(app, Msg::Enabled(false)))
        .each(|app| if enabled(&app.decisions().policy) { vec![(String::new(), "Unattended prompts: wait for someone".to_owned())] } else { vec![] }),
];

#[doc(hidden)]
pub fn own(msg: Msg) -> Message { Message::from(msg) }

#[doc(hidden)]
pub fn enabled(policy: &UnattendedSettings) -> bool { KINDS.into_iter().any(|k| policy.for_kind(k).is_some()) }

fn policy_mut(p: &mut UnattendedSettings, kind: DecisionKind) -> &mut Option<DecisionDefault> {
    match kind {
        DecisionKind::Approval => &mut p.approval,
        DecisionKind::Question => &mut p.question,
        DecisionKind::Plan => &mut p.plan,
        DecisionKind::Form => &mut p.form,
    }
}

fn sync_cards(session: &mut Session) -> Vec<Decision> {
    let (dom, cards) = (&session.dom, &mut session.cards.get_mut::<Cards>().cards);
    let decisions: Vec<Decision> = dom.iter().filter_map(|node| Decision::from_node(dom, node)).collect();
    cards.retain(|id, _| decisions.iter().any(|d| d.id == *id));
    let mut fresh = Vec::new();
    for decision in decisions {
        match cards.get_mut(&decision.id) {
            Some(card) => card.refresh(decision),
            None => {
                fresh.extend(decision.is_waiting().then(|| decision.clone()));
                cards.insert(decision.id, Card::new(decision));
            }
        }
    }
    fresh
}

fn sync(app: &mut App, session: &SessionId) -> Task<Message> {
    // A focused detached tile must not hide the pending prompt while the main window sits in the tray.
    let background = omgui_ui_core::shell::windows::in_tray(app) || omgui_ui_core::shell::windows::background(app);
    let Some(open) = app.sessions_mut().get_mut(session.as_str()) else { return Task::none() };
    let fresh = sync_cards(open);
    if !background || !open.is_local() {
        return Task::none();
    }
    let title = open.summary().map_or("A session", |s| s.title.as_str()).to_owned();
    Task::batch(fresh.into_iter().map(|d| notification(session, &format!("{title} {}", card::notice(d.kind)), &d.summary())))
}

fn notification(session: &SessionId, title: &str, body: &str) -> Task<Message> {
    let mut n = notify_rust::Notification::new();
    n.appname("omgui").summary(title).body(body);
    #[cfg(windows)]
    {
        let session = session.clone();
        Task::perform(show(n), move |r| match r {
            Ok(true) => own(Msg::OpenNotification(session.clone())),
            other => own(Msg::Notified(other.map(drop))),
        })
    }
    #[cfg(not(windows))]
    {
        let _ = session;
        Task::perform(show(n), |r| own(Msg::Notified(r.map(drop))))
    }
}

async fn show(n: notify_rust::Notification) -> Result<bool, String> {
    let failed = |e: &dyn fmt::Display| format!("system notification failed: {e}");
    // `show_async` only exists on macOS behind the `preview-macos-un` feature.
    #[cfg(all(unix, not(target_os = "macos")))]
    let shown = n.show_async().await.map(|_| false);
    #[cfg(target_os = "macos")]
    let shown = {
        let (sender, receiver) = futures::channel::oneshot::channel();
        std::thread::spawn(move || drop(sender.send(n.show().map(|_| false))));
        receiver.await.map_err(|e| failed(&e))?
    };
    #[cfg(windows)]
    let shown = {
        let (sender, receiver) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let shown = n.show().and_then(|handle| {
                let activated = std::cell::Cell::new(false);
                // notify-rust 4.19 can't route clicks after the banner expires.
                handle.wait_for_response(|response: &notify_rust::NotificationResponse| {
                    activated.set(!matches!(response, notify_rust::NotificationResponse::Closed(_)));
                })?;
                Ok(activated.into_inner())
            });
            let _ = sender.send(shown);
        });
        receiver.await.map_err(|e| failed(&e))?
    };
    shown.map_err(|e| failed(&e))
}

pub fn card<'a>(app: &'a App, session: &SessionId, node: NodeId) -> Element<'a, Message> {
    let key = session.as_str();
    let Some((session, card)) = app.sessions().get(key).and_then(|s| Some((s, cards(s)?.cards.get(&node)?))) else { return plain("Decision no longer available", T::Body).into() };
    let view_only = session.remote().is_some_and(|remote| remote.view_only());
    let focused = app.shell.screen.is_none() && omgui_ui_session::sessions::subagents::decision_session(app) == Some(key)
        && cards(session).and_then(|c| c.focused(view_only)).is_some_and(|c| c.decision.id == node);
    let t = tokens();
    let by = card.decision.by.as_deref().map(|by| answerer(app, by));
    let cx = Cx { focused, view_only, by, markdown: kit::markdown(&t) };
    let key = key.to_owned();
    card.view(&cx).map(move |m| own(Msg::Card(key.clone(), m)))
}

/// Who answered a decision: the app's delegated Antigravity policy, or a node/peer's display name.
fn answerer(app: &App, by: &str) -> String {
    if by == "antigravity-policy" {
        return "Antigravity policy".to_owned();
    }
    omgui_ui_session::sessions::remote::peer_name(app, by)
}

pub fn focused(app: &App) -> bool { focused_card(app).is_some() }

fn focused_card(app: &App) -> Option<&Card> {
    if app.shell.screen.is_some() { return None }
    let session = app.sessions().get(omgui_ui_session::sessions::subagents::decision_session(app)?)?;
    cards(session)?.focused(session.remote().is_some_and(|remote| remote.view_only()))
}

pub fn dismiss(app: &mut App) -> Task<Message> { shortcut(app, Shortcut::Dismiss) }
fn shortcut(app: &mut App, key: Shortcut) -> Task<Message> {
    match omgui_ui_session::sessions::subagents::decision_session(app).map(str::to_owned) {
        Some(session) => update(app, Msg::Card(session, CardMsg::Shortcut(key))),
        None => Task::none(),
    }
}

pub fn answer_failed(app: &mut App, session: &str, decision: NodeId, error: Option<String>) {
    if let Some(card) = app.sessions_mut().get_mut(session).and_then(|s| s.cards.get_mut::<Cards>().cards.get_mut(&decision)) {
        card.pending = false;
    }
    if let Some(error) = error {
        app.notify(format!("The answer wasn't taken: {error}"));
    }
}

pub fn is_open(session: &Session, decision: NodeId) -> bool {
    cards(session).and_then(|c| c.cards.get(&decision)).is_some_and(Card::open)
}

/// Route through the owner of the displayed decision. Local decisions are bound
/// to the harness instance that the frontend displayed, not a later replacement.
pub fn answer(app: &mut App, session: SessionId, decision: NodeId, answer: Answer) -> Task<Message> {
    let key = session.to_string();
    if app.sessions().get(&key).is_some_and(|s| s.remote().is_some()) {
        return omgui_ui_session::sessions::remote::answer(app, &session, decision, answer);
    }
    let Some(running) = app.sessions().get(&key).and_then(|session| session.live_harness()) else {
        answer_failed(app, &key, decision, Some("the session is no longer running".into()));
        return Task::none();
    };
    let result = app.services.application.answer_bound(&key, running, decision, answer);
    if let Some(card) = app.sessions_mut().get_mut(&key).and_then(|s| s.cards.get_mut::<Cards>().cards.get_mut(&decision)) {
        card.pending = true;
    }
    Task::perform(result, move |result| own(Msg::Answered { session: key.clone(), decision, result: result.map_err(|e| e.msg) }))
}

fn card_msg(app: &mut App, key: String, msg: CardMsg) -> Task<Message> {
    if let CardMsg::Link(uri) = &msg {
        app.open_link(uri.as_str());
        return Task::none();
    }
    let Some(session) = app.sessions_mut().get_mut(&key) else { return Task::none() };
    let view_only = session.remote().is_some_and(|remote| remote.view_only());
    let cards = session.cards.get_mut::<Cards>();
    if let CardMsg::ToggleDiff(id) = msg {
        if let Some(card) = cards.cards.get_mut(&id) {
            card.show_full = !card.show_full;
        }
        return Task::none();
    }
    let id = match &msg {
        CardMsg::Shortcut(_) => cards.focused(view_only).map(|c| c.decision.id),
        CardMsg::Choose(id, _) | CardMsg::Submit(id) | CardMsg::Skip(id) | CardMsg::Text(id, _) | CardMsg::SubmitText(id) | CardMsg::EditPlan(id, _) | CardMsg::CancelEdit(id) | CardMsg::Field(id, ..) => {
            (!view_only).then_some(*id)
        }
        CardMsg::Link(_) | CardMsg::ToggleDiff(_) => None,
    };
    let Some((id, card)) = id.and_then(|id| Some((id, cards.cards.get_mut(&id).filter(|c| c.open())?))) else { return Task::none() };
    let reply = match msg {
        CardMsg::Shortcut(Shortcut::Pick(index)) => {
            card.pick(index);
            None
        }
        CardMsg::Shortcut(Shortcut::Confirm) | CardMsg::Submit(_) => card.confirm(),
        CardMsg::Shortcut(Shortcut::Dismiss) | CardMsg::Skip(_) => card.dismiss(),
        CardMsg::Choose(_, index) => card.choose(index),
        CardMsg::SubmitText(_) => card.submit_text(),
        CardMsg::Text(_, text) => {
            card.text = text;
            None
        }
        CardMsg::EditPlan(_, action) => {
            if let Some(editor) = &mut card.editor {
                editor.perform(action);
            }
            None
        }
        CardMsg::CancelEdit(_) => {
            card.editor = None;
            None
        }
        CardMsg::Field(_, index, input) => {
            card.set_field(index, input);
            None
        }
        CardMsg::Link(_) | CardMsg::ToggleDiff(_) => None,
    };
    let Some((values, reason)) = reply else { return Task::none() };
    card.pending = true;
    let by = app.services.node.key.clone();
    answer(app, SessionId::from(key.as_str()), id, Answer { values, reason, by })
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let mut policy = app.decisions().policy.clone();
    let timeout = KINDS.into_iter().find_map(|k| policy.for_kind(k).map(|d| d.timeout_secs)).unwrap_or(300);
    let fresh = |answer: &str| DecisionDefault { timeout_secs: timeout, answer: answer.to_owned(), reason: None };
    match msg {
        Msg::Card(key, msg) => return card_msg(app, key, msg),
        Msg::Key(key) if !omgui_ui_core::shell::confirming_script(app) => return shortcut(app, key),
        Msg::Key(_) => return Task::none(),
        Msg::Close => return omgui_ui_core::shell::close_screen(app, "decisions"),
        Msg::Notified(Err(error)) if !app.decisions().notify_failed => {
            app.decisions_mut().notify_failed = true;
            app.notify(format!("System notifications are unavailable: {error}"));
        }
        Msg::Notified(_) => {}
        #[cfg(windows)]
        Msg::OpenNotification(session) => return (omgui_ui_session::hooks::notifications(app).open)(app, session),
        Msg::Answered { session, decision, result: Err(error) } => answer_failed(app, &session, decision, Some(error)),
        Msg::Answered { .. } => {}
        Msg::Enabled(true) => {
            for (kind, answer) in [(DecisionKind::Approval, answer::DENY), (DecisionKind::Plan, answer::REJECT)] {
                policy_mut(&mut policy, kind).get_or_insert_with(|| fresh(answer));
            }
        }
        Msg::Enabled(false) => policy = UnattendedSettings::default(),
        Msg::Default(kind, None) => *policy_mut(&mut policy, kind) = None,
        Msg::Default(kind, Some(answer)) => match policy_mut(&mut policy, kind) {
            Some(d) if d.answer == answer => {}
            Some(d) => (d.answer, d.reason) = (answer, None),
            empty => *empty = Some(fresh(&answer)),
        },
        Msg::Timeout(kind, Secs(secs)) => {
            if let Some(d) = policy_mut(&mut policy, kind) {
                d.timeout_secs = secs.max(1);
            }
        }
    }
    if policy != app.decisions().policy {
        app.decisions_mut().policy = policy.clone();
        app.services.application.set_unattended(policy.clone());
        app.edit_config(WHAT, |config| config.unattended = policy);
    }
    Task::none()
}

pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    match change {
        Change::Activated(Some(id)) | Change::Loaded(id) => sync(app, id),
        #[cfg(windows)]
        Change::TurnEnded { session, .. } if omgui_ui_core::shell::windows::in_tray(app) => {
            let Some(open) = app.sessions().get(session.as_str()).filter(|s| s.is_local()) else { return Task::none() };
            let title = open.summary().map_or("A session", |s| s.title.as_str());
            notification(session, &format!("{title} finished a turn"), "")
        }
        Change::Patch(id, patch) => {
            let touches = match &patch.op {
                Op::Insert { kind, .. } => *kind == ElementKind::Decision,
                Op::Set { .. } => app.sessions().get(id.as_str()).and_then(|s| s.dom.get(patch.node)).is_some_and(|n| n.kind == ElementKind::Decision),
                Op::Remove => true,
                Op::Append { .. } => false,
            };
            if touches { sync(app, id) } else { Task::none() }
        }
        _ => Task::none(),
    }
}

pub fn subscription(app: &App) -> Subscription<Message> {
    // Approval numbers and Enter belong to the focusable choices, not ignored
    // events from the composer, reason field, or another chat.
    if focused_card(app).is_some_and(|c| c.decision.kind != DecisionKind::Approval)
        && !app.shell.palette.is_open() && app.shell.windows.overlay.is_none()
    {
        iced::event::listen_with(|event, status, _| match (event, status) {
            (iced::Event::Keyboard(event), iced::event::Status::Ignored) => key_shortcut(&event).map(|k| own(Msg::Key(k))),
            _ => None,
        })
    } else {
        Subscription::none()
    }
}

fn key_shortcut(event: &keyboard::Event) -> Option<Shortcut> {
    let keyboard::Event::KeyPressed { key, modifiers, .. } = event else { return None };
    if modifiers.control() || modifiers.alt() || modifiers.logo() {
        return None;
    }
    match key.as_ref() {
        keyboard::Key::Named(keyboard::key::Named::Enter) => Some(Shortcut::Confirm),
        keyboard::Key::Character(c) => c.parse::<usize>().ok().filter(|n| (1..=9).contains(n)).map(|n| Shortcut::Pick(n - 1)),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Preset(Option<String>, &'static str);

impl fmt::Display for Preset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(self.1) }
}

pub fn view_screen(app: &App) -> Element<'_, Message> {
    let waiting = app.sessions().open.values().filter(|s| s.remote().is_none()).flat_map(|s| cards(s).into_iter().flat_map(|c| c.cards.values())).filter(|c| c.decision.is_waiting()).count();
    let waiting = match waiting {
        0 => "No prompt is waiting.".to_owned(),
        1 => "1 prompt is waiting.".to_owned(),
        n => format!("{n} prompts are waiting."),
    };
    let policy = &app.decisions().policy;
    let header = section_header("Unattended prompts", [text_button("Done", ButtonKind::Secondary, Some(own(Msg::Close)))]);
    let toggle = row![plain("Answer waiting prompts after a timeout", T::Label).width(Fill), toggler(enabled(policy)).on_toggle(|on| own(Msg::Enabled(on)))];
    let note = "For unattended runs: a prompt nobody answers in time gets the default set for its kind, recorded as answered by timeout. A kind set to wait is never answered for you.";
    let settings = column![toggle.spacing(sp(Sp::M)).align_y(Vertical::Center), label(note, T::Caption, Tone::Muted)].extend(KINDS.map(|kind| kind_row(policy, kind))).spacing(sp(Sp::M));
    let body = column![header, panel(settings).width(Fill), label(waiting, T::Caption, Tone::Muted)].spacing(sp(Sp::L)).max_width(width(LayoutRole::ContentWidth));
    scrollable(container(body).center_x(Fill).padding(sp(Sp::Xl))).height(Fill).into()
}

fn kind_row(policy: &UnattendedSettings, kind: DecisionKind) -> Element<'_, Message> {
    let default = policy.for_kind(kind);
    let (control_w, timeout_w) = (Length::Fixed(width(LayoutRole::ListWidth)), Length::Fixed(sp(Sp::Xl) * 4.0));
    let presets = decision::presets(kind);
    let control: Element<'_, Message> = if presets.is_empty() {
        input("Option or typed answer; empty waits", default.map_or("", |d| d.answer.as_str()), T::Label, [sp(Sp::Xs), sp(Sp::S)])
            .on_input(move |typed| own(Msg::Default(kind, (!typed.trim().is_empty()).then_some(typed)))).width(control_w).into()
    } else {
        let choices: Vec<Preset> = std::iter::once(Preset(None, "Wait for someone")).chain(presets.into_iter().map(|(a, l)| Preset(Some(a.to_owned()), l))).collect();
        let selected = default.map(|d| d.answer.as_str());
        let current = choices.iter().find(|c| c.0.as_deref() == selected).cloned().unwrap_or(Preset(selected.map(str::to_owned), "Value from the config file"));
        select(choices, Some(current), move |c: Preset| own(Msg::Default(kind, c.0)), T::Label, |pick| pick.width(control_w))
    };
    let timeout: Element<'_, Message> = match default {
        Some(d) => {
            let mut options: Vec<Secs> = TIMEOUTS.map(Secs).to_vec();
            if !TIMEOUTS.contains(&d.timeout_secs) {
                options.push(Secs(d.timeout_secs));
            }
            select(options, Some(Secs(d.timeout_secs)), move |t| own(Msg::Timeout(kind, t)), T::Label, |pick| pick.width(timeout_w))
        }
        None => space().width(timeout_w).into(),
    };
    row![plain(card::settings_label(kind), T::Label).width(Fill), control, timeout].spacing(sp(Sp::M)).align_y(Vertical::Center).into()
}
