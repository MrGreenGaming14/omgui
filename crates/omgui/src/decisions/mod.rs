mod card;
mod form;

pub use card::answer_label;
pub(crate) use card::Decision;

use crate::sessions::StateAccess as _;
use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use iced::alignment::Vertical;
use iced::widget::{column, container, markdown, pick_list, row, scrollable, space, text_editor, text_input, toggler};
use iced::{Element, Fill, Length, Subscription, Task, keyboard, time};
use omgui_bus::SessionId;
use omgui_contracts::harness::Answer;
use omgui_core::{DecisionKind, ElementKind, NodeId, Op, answer, attr};
use omgui_settings::app::{DecisionDefault, UnattendedSettings};

use crate::app::{App, Message};
use crate::commands::Command;
use crate::kit::style::{self as kit, ButtonKind, Tone};
use crate::kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, sp, text_size as ts, tokens, width};
use crate::kit::widgets::{card as panel, label, plain, section_header, text_button};
use crate::sessions::{Change, Session};
use card::{Card, Cx};

pub const TIMEOUT_BY: &str = "timeout";
const TICK: Duration = Duration::from_millis(500);
const TIMEOUTS: [u64; 6] = [30, 60, 120, 300, 900, 1800];
const KINDS: [DecisionKind; 4] = [DecisionKind::Approval, DecisionKind::Question, DecisionKind::Plan, DecisionKind::Form];
const WHAT: &str = "unattended prompt settings";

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
    Tick(i64),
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

impl crate::app::FeatureMsg for Msg {
    fn update(self, app: &mut crate::app::App) -> iced::Task<crate::app::Message> { update(app, self) }
}


#[derive(Default)]
pub struct Cards { cards: BTreeMap<NodeId, Card> }

impl Cards {
    fn focused(&self, view_only: bool) -> Option<NodeId> { if view_only { None } else { self.cards.values().find(|c| c.open()).map(|c| c.decision.id) } }
}

#[derive(Default)]
pub struct State {
    pub(crate) policy: UnattendedSettings,
    notify_failed: bool,
}

/// Reaches this feature's state in [`App`](crate::app::App).
pub trait StateAccess {
    fn decisions(&self) -> &State;
    fn decisions_mut(&mut self) -> &mut State;
}

impl StateAccess for crate::app::App {
    fn decisions(&self) -> &State { self.state() }
    fn decisions_mut(&mut self) -> &mut State { self.state_mut() }
}


pub const COMMANDS: &[Command] = &[
    Command::new("decisions.settings", "Unattended prompt settings", "Settings", |app, _| crate::shell::show_screen(app, "decisions")),
    Command::new("decisions.unattended.on", "", "Settings", |app, _| update(app, Msg::Enabled(true)))
        .each(|app| if enabled(&app.decisions().policy) { vec![] } else { vec![(String::new(), "Unattended prompts: deny approvals and reject plans after 5 min".to_owned())] }),
    Command::new("decisions.unattended.off", "", "Settings", |app, _| update(app, Msg::Enabled(false)))
        .each(|app| if enabled(&app.decisions().policy) { vec![(String::new(), "Unattended prompts: wait for someone".to_owned())] } else { vec![] }),
];

fn own(msg: Msg) -> Message { Message::from(msg) }

fn enabled(policy: &UnattendedSettings) -> bool { KINDS.into_iter().any(|k| policy.for_kind(k).is_some()) }

fn policy_mut(p: &mut UnattendedSettings, kind: DecisionKind) -> &mut Option<DecisionDefault> {
    match kind {
        DecisionKind::Approval => &mut p.approval,
        DecisionKind::Question => &mut p.question,
        DecisionKind::Plan => &mut p.plan,
        DecisionKind::Form => &mut p.form,
    }
}

fn deadline(card: &Card, policy: &UnattendedSettings) -> Option<i64> {
    if !card.open() || card.fired {
        return None;
    }
    let after = |d: &DecisionDefault| card.since.saturating_add(i64::try_from(d.timeout_secs.saturating_mul(1000)).unwrap_or(i64::MAX));
    card.own.as_ref().map(|(d, _)| *d).or_else(|| policy.for_kind(card.decision.kind).map(after))
}

fn policy_answer(policy: &UnattendedSettings, d: &Decision) -> Option<Answer> {
    let default = policy.for_kind(d.kind)?;
    let (value, refuses) = d.policy(&default.answer)?;
    let waited = refuses.then(|| format!("Nobody answered within {}", Secs(default.timeout_secs)));
    Some(Answer { values: vec![value], reason: default.reason.clone().or(waited), by: TIMEOUT_BY.to_owned() })
}

fn timeout_answer(card: &Card, policy: &UnattendedSettings, delegated: bool) -> Option<Answer> {
    let answer = card.own.as_ref().map(|(_, answer)| answer.clone()).or_else(|| policy_answer(policy, &card.decision))?;
    if delegated && card.decision.kind == DecisionKind::Approval && !matches!(answer.values.as_slice(), [value] if value == answer::DENY) {
        return None;
    }
    Some(answer)
}

fn sync_cards(session: &mut Session) -> Vec<Decision> {
    let now = omgui_util::time::now_ms();
    let (dom, cards) = (&session.dom, &mut session.cards.cards);
    let decisions: Vec<Decision> = dom.iter().filter_map(|node| Decision::from_node(dom, node)).collect();
    cards.retain(|id, _| decisions.iter().any(|d| d.id == *id));
    let mut fresh = Vec::new();
    for decision in decisions {
        match cards.get_mut(&decision.id) {
            Some(card) => card.refresh(decision),
            None => {
                fresh.extend(decision.is_waiting().then(|| decision.clone()));
                cards.insert(decision.id, Card::new(decision, now));
            }
        }
    }
    fresh
}

fn sync(app: &mut App, session: &SessionId) -> Task<Message> {
    // A focused detached tile must not hide the pending prompt while the main window sits in the tray.
    let background = crate::shell::windows::in_tray(app) || crate::shell::windows::background(app);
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
    let Some((session, card)) = app.sessions().get(key).and_then(|s| Some((s, s.cards.cards.get(&node)?))) else { return plain("Decision no longer available", T::Body).into() };
    let view_only = session.remote().is_some_and(|remote| remote.view_only());
    let focused = app.shell.screen.is_none() && crate::panels::subagents::decision_session(app) == Some(key)
        && session.cards.focused(view_only) == Some(node);
    let t = tokens();
    let by = card.decision.by.as_deref().map(|by| crate::settings::peers::name(app, by));
    let cx = Cx { focused, view_only, by, markdown: kit::markdown(&t) };
    let key = key.to_owned();
    card.view(&cx).map(move |m| own(Msg::Card(key.clone(), m)))
}

pub fn focused(app: &App) -> bool {
    app.shell.screen.is_none() && crate::panels::subagents::decision_session(app).and_then(|key| app.sessions().get(key))
        .is_some_and(|s| s.cards.focused(s.remote().is_some_and(|remote| remote.view_only())).is_some())
}

pub fn dismiss(app: &mut App) -> Task<Message> { shortcut(app, Shortcut::Dismiss) }
fn shortcut(app: &mut App, key: Shortcut) -> Task<Message> {
    match crate::panels::subagents::decision_session(app).map(str::to_owned) {
        Some(session) => update(app, Msg::Card(session, CardMsg::Shortcut(key))),
        None => Task::none(),
    }
}

pub fn answer_failed(app: &mut App, session: &str, decision: NodeId, error: Option<String>) {
    if let Some(card) = app.sessions_mut().get_mut(session).and_then(|s| s.cards.cards.get_mut(&decision)) {
        card.pending = false;
    }
    if let Some(error) = error {
        app.notify(format!("The answer wasn't taken: {error}"));
    }
}

pub(crate) fn is_open(session: &Session, decision: NodeId) -> bool {
    session.cards.cards.get(&decision).is_some_and(Card::open)
}

pub fn answer(app: &mut App, session: SessionId, decision: NodeId, answer: Answer) -> Task<Message> {
    let key = session.to_string();
    if app.sessions().get(&key).is_some_and(|s| s.remote().is_some()) {
        return crate::sessions::remote::answer(app, decision, answer);
    }
    if let Some(card) = app.sessions_mut().get_mut(&key).and_then(|s| s.cards.cards.get_mut(&decision)) {
        card.pending = true;
    }
    if let Some(result) = crate::tools::answer_delegated_question(app, &session, decision, &answer) {
        return Task::done(own(Msg::Answered { session: key, decision, result }));
    }
    match crate::tools::answer_card(app, &session, decision, &answer) {
        Some(Err(_)) => answer_failed(app, &key, decision, None),
        Some(Ok(())) => {}
        None => {
            let Some(open) = app.sessions().get(&key) else {
                answer_failed(app, &key, decision, None);
                return Task::none();
            };
            if omgui_session::plan::is_app_plan(&open.dom, decision) {
                return crate::sessions::plan::answer_plan(app, session, decision, answer);
            }
            let Some(harness) = open.harness.clone() else {
                answer_failed(app, &key, decision, None);
                if answer.by != TIMEOUT_BY {
                    app.notify("This session's harness isn't running; send a prompt to resume it, then answer");
                }
                return Task::none();
            };
            return Task::perform(async move { harness.answer(decision, answer).await.map_err(|e| e.msg) }, move |result| {
                own(Msg::Answered { session: key.clone(), decision, result })
            });
        }
    }
    Task::none()
}

fn card_msg(app: &mut App, key: String, msg: CardMsg) -> Task<Message> {
    if let CardMsg::Link(uri) = &msg {
        app.open_link(uri.as_str());
        return Task::none();
    }
    let Some(session) = app.sessions_mut().get_mut(&key) else { return Task::none() };
    let view_only = session.remote().is_some_and(|remote| remote.view_only());
    let cards = &mut session.cards;
    if let CardMsg::ToggleDiff(id) = msg {
        if let Some(card) = cards.cards.get_mut(&id) {
            card.show_full = !card.show_full;
        }
        return Task::none();
    }
    let id = match &msg {
        CardMsg::Shortcut(_) => cards.focused(view_only),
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
        Msg::Key(key) if !crate::shell::confirming_script(app) => return shortcut(app, key),
        Msg::Key(_) => return Task::none(),
        Msg::Close => return crate::shell::close_screen(app, "decisions"),
        Msg::Tick(now) => {
            let mut due = Vec::new();
            let (decisions, sessions) = app.states_mut::<State, crate::sessions::State>();
            let policy = &decisions.policy;
            for (key, session) in &mut sessions.open {
                let delegated = session.dom.root().is_some_and(|root| root.attr(attr::DELEGATED_ACCESS).is_some());
                for card in session.cards.cards.values_mut().filter(|c| deadline(c, policy).is_some_and(|d| d <= now)) {
                    card.fired = true;
                    if let Some(answer) = timeout_answer(card, policy, delegated) {
                        card.pending |= card.open();
                        due.push((SessionId::from(key.as_str()), card.decision.id, answer));
                    }
                }
            }
            return Task::batch(due.into_iter().map(|(session, decision, a)| answer(app, session, decision, a)).collect::<Vec<_>>());
        }
        Msg::Notified(Err(error)) if !app.decisions().notify_failed => {
            app.decisions_mut().notify_failed = true;
            app.notify(format!("System notifications are unavailable: {error}"));
        }
        Msg::Notified(_) => {}
        #[cfg(windows)]
        Msg::OpenNotification(session) => {
            let restored = crate::shell::tray::restore(app);
            let opened = crate::shell::sidebar::open_session(app, session.to_string());
            return Task::batch([restored, opened]);
        }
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
        app.edit_config(WHAT, |config| config.unattended = policy);
    }
    Task::none()
}

pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    match change {
        Change::Activated(Some(id)) | Change::Loaded(id) => sync(app, id),
        #[cfg(windows)]
        Change::TurnEnded { session, .. } if crate::shell::windows::in_tray(app) => {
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
    let keys = if focused(app) && !crate::shell::confirming_script(app) {
        keyboard::listen().filter_map(|e| key_shortcut(&e).map(|k| own(Msg::Key(k))))
    } else {
        Subscription::none()
    };
    let policy = &app.decisions().policy;
    let pending = app.sessions().open.values().flat_map(|s| s.cards.cards.values()).any(|c| deadline(c, policy).is_some());
    let clock = if pending { time::every(TICK).map(|_| own(Msg::Tick(omgui_util::time::now_ms()))) } else { Subscription::none() };
    Subscription::batch([keys, clock])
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

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Secs(pub u64);

impl fmt::Display for Secs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { if self.0 >= 60 && self.0.is_multiple_of(60) { write!(f, "{} min", self.0 / 60) } else { write!(f, "{} s", self.0) } }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Preset(Option<String>, &'static str);

impl fmt::Display for Preset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(self.1) }
}

pub fn view_screen(app: &App) -> Element<'_, Message> {
    let waiting = app.sessions().open.values().filter(|s| s.remote().is_none()).flat_map(|s| s.cards.cards.values()).filter(|c| c.decision.is_waiting()).count();
    let waiting = match waiting {
        0 => "No prompt is waiting.".to_owned(),
        1 => "1 prompt is waiting.".to_owned(),
        n => format!("{n} prompts are waiting."),
    };
    let policy = &app.decisions().policy;
    let header = section_header("Unattended prompts", [text_button("Done", ButtonKind::Secondary, Some(own(Msg::Close)))]);
    let toggle = row![plain("Answer waiting prompts after a timeout", T::Label).width(Fill), toggler(enabled(policy)).on_toggle(|on| own(Msg::Enabled(on))).size(ts(T::Heading))];
    let note = "For unattended runs: a prompt nobody answers in time gets the default set for its kind, recorded as answered by timeout. A kind set to wait is never answered for you.";
    let settings = column![toggle.spacing(sp(Sp::M)).align_y(Vertical::Center), label(note, T::Caption, Tone::Muted)].extend(KINDS.map(|kind| kind_row(policy, kind))).spacing(sp(Sp::M));
    let body = column![header, panel(settings).width(Fill), label(waiting, T::Caption, Tone::Muted)].spacing(sp(Sp::L)).max_width(width(LayoutRole::ContentWidth));
    scrollable(container(body).center_x(Fill).padding(sp(Sp::Xl))).height(Fill).into()
}

fn kind_row(policy: &UnattendedSettings, kind: DecisionKind) -> Element<'_, Message> {
    let default = policy.for_kind(kind);
    let (control_w, timeout_w) = (Length::Fixed(width(LayoutRole::ListWidth)), Length::Fixed(sp(Sp::Xl) * 4.0));
    let presets = card::presets(kind);
    let control: Element<'_, Message> = if presets.is_empty() {
        let input = text_input("Option or typed answer; empty waits", default.map_or("", |d| d.answer.as_str()));
        let input = input.on_input(move |typed| own(Msg::Default(kind, (!typed.trim().is_empty()).then_some(typed))));
        input.size(ts(T::Label)).font(tokens().font(T::Label)).padding([sp(Sp::Xs), sp(Sp::S)]).style(kit::input).width(control_w).into()
    } else {
        let choices: Vec<Preset> = std::iter::once(Preset(None, "Wait for someone")).chain(presets.into_iter().map(|(a, l)| Preset(Some(a.to_owned()), l))).collect();
        let selected = default.map(|d| d.answer.as_str());
        let current = choices.iter().find(|c| c.0.as_deref() == selected).cloned().unwrap_or(Preset(selected.map(str::to_owned), "Value from the config file"));
        pick_list(choices, Some(current), move |c: Preset| own(Msg::Default(kind, c.0))).text_size(ts(T::Label)).font(tokens().font(T::Label)).style(kit::pick).width(control_w).into()
    };
    let timeout: Element<'_, Message> = match default {
        Some(d) => {
            let mut options: Vec<Secs> = TIMEOUTS.map(Secs).to_vec();
            if !TIMEOUTS.contains(&d.timeout_secs) {
                options.push(Secs(d.timeout_secs));
            }
            pick_list(options, Some(Secs(d.timeout_secs)), move |t| own(Msg::Timeout(kind, t))).text_size(ts(T::Label)).font(tokens().font(T::Label)).style(kit::pick).width(timeout_w).into()
        }
        None => space().width(timeout_w).into(),
    };
    row![plain(card::settings_label(kind), T::Label).width(Fill), control, timeout].spacing(sp(Sp::M)).align_y(Vertical::Center).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_core::attr;

    #[test]
    fn approval_cards_answer_by_key_and_the_policy_toggles_and_saves() {
        let mut test = crate::app::tests::TestApp::test("fake");
        test.session("hello");
        test.prompt("ask");
        test.until("the approval card takes keys", focused);
        test.send(own(Msg::Key(Shortcut::Pick(0))));
        test.send(own(Msg::Key(Shortcut::Confirm)));
        let answered = |app: &App| app.sessions().active().is_some_and(|s| s.dom.iter().any(|n| n.kind == ElementKind::Decision && n.str_attr(attr::STATUS) == Some("answered")));
        test.until("the approval is answered", |app| !focused(app) && answered(app));
        for (command, on) in [("decisions.unattended.on", true), ("decisions.unattended.off", false)] {
            test.command(command);
            assert_eq!(enabled(&test.app.decisions().policy), on);
            assert_eq!(test.app.read_config(WHAT).map(|c| enabled(&c.unattended)), Some(on), "{command} saves");
        }
    }

    #[test]
    fn forms_validate_and_answer_one_object() {
        let schema = r#"{"properties":{"n":{"type":"integer"},"ok":{"type":"boolean","default":true},"pick":{"enum":["a","b"]}},"required":["n"]}"#;
        let cases: [(&str, Option<&str>); 3] = [("", None), ("x", None), ("4", Some(r#"{"n":4,"ok":true}"#))];
        for (typed, want) in cases {
            let mut form = form::Form::parse(schema).unwrap();
            form.set(0, form::FieldValue::Text(typed.to_owned()));
            assert_eq!(form.submit().as_deref(), want, "typed {typed:?}");
        }
        assert!(form::Form::parse(r#"{"properties":{"x":{"type":"object"}}}"#).unwrap_err().contains("unsupported type"));
    }

    #[test]
    fn unattended_timeouts_never_grant_a_delegated_childs_approval() {
        let approval = Decision {
            id: NodeId(1), kind: DecisionKind::Approval, status: omgui_core::DecisionStatus::Waiting, title: Some("Run?".into()), body: "write files".into(), options: vec!["yes".into(), "no".into()],
            multi: false, answer: Vec::new(), by: None, reason: None, fields: None, default: Vec::new(), timeout_ms: Some(1000), created: None, tool: None, harness: Some("omp".into()),
        };
        let policy = |value: &str| UnattendedSettings { approval: Some(DecisionDefault { timeout_secs: 60, answer: value.to_owned(), reason: None }), ..Default::default() };
        let card = Card::new(approval.clone(), 0);
        let values = |configured: &str, delegated| timeout_answer(&card, &policy(configured), delegated).map(|answer| answer.values);
        assert_eq!(values(answer::ALLOW_ONCE, false), Some(vec![answer::ALLOW_ONCE.to_owned()]));
        assert_eq!(values(answer::ALLOW_ONCE, true), None, "a delegated child's approval waits for the user");
        assert_eq!(values(answer::DENY, true), Some(vec![answer::DENY.to_owned()]), "refusals still apply");
        for (default, permitted) in [(answer::ALLOW_ONCE, false), (answer::ALLOW_SESSION, false), (answer::DENY, true)] {
            let card = Card::new(Decision {
                options: vec![answer::ALLOW_SESSION.into()], timeout_ms: Some(1000), default: vec![default.into()], ..approval.clone()
            }, 0);
            assert_eq!(timeout_answer(&card, &policy(answer::DENY), false).unwrap().values, [default]);
            assert_eq!(timeout_answer(&card, &policy(answer::ALLOW_ONCE), true).is_some(), permitted);
        }
    }
}
