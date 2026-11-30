//! Decision cards of every open session, drawn inline in the transcript and answered through the session's harness,
//! with background notifications, unattended timeouts and their settings screen.

mod card;
mod form;

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::time::Duration;

use iced::alignment::Vertical;
use iced::widget::{column, container, markdown, pick_list, row, scrollable, space, text, text_editor, text_input, toggler};
use iced::{Element, Fill, Length, Subscription, Task, event, keyboard, time, window};
use loa_bus::SessionId;
use loa_contracts::harness::Answer;
use loa_core::{DecisionKind, Dom, ElementKind, NodeId, Op, answer, attr};
use loa_settings::app::{DecisionDefault, UnattendedSettings};

use crate::app::{App, Message};
use crate::commands::Command;
use crate::kit::style::{self as kit, ButtonKind, Tone};
use crate::kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, sp, text_size as ts, tokens, width};
use crate::kit::widgets::{card as panel, label, section_header, text_button};
use crate::live::Change;
use card::{Card, Cx, Decision};

/// `by` of an answer applied because an unattended timeout passed.
pub const TIMEOUT_BY: &str = "timeout";
/// The card set of a peer's session mirror (see [`sync_remote`]).
const PEER: &str = "\u{0}peer";
/// How often pending unattended timeouts are checked.
const TICK: Duration = Duration::from_millis(500);
const TIMEOUTS: [u64; 6] = [30, 60, 120, 300, 900, 1800];
const KINDS: [DecisionKind; 4] = [DecisionKind::Approval, DecisionKind::Question, DecisionKind::Plan, DecisionKind::Form];
const WHAT: &str = "unattended prompt settings";

/// Number key `n` picks option `n - 1`, Enter confirms, Esc skips, denies or rejects.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Shortcut { Pick(usize), Confirm, Dismiss }

/// What the user typed or picked into a form field; `Toggle(n)` flips option `n` of a multi field.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldInput { Text(String), Bool(bool), Choice(usize), Toggle(usize) }

#[derive(Clone, Debug)]
pub enum CardMsg {
    Choose(NodeId, usize), Submit(NodeId), Skip(NodeId), Text(NodeId, String), SubmitText(NodeId), EditPlan(NodeId, text_editor::Action),
    CancelEdit(NodeId), Field(NodeId, usize, FieldInput), Shortcut(Shortcut), Link(markdown::Uri), ToggleDiff(NodeId),
}

#[derive(Clone, Debug)]
pub enum Msg {
    /// A card message of one card set (a session id).
    Card(String, CardMsg),
    Focused(bool),
    Tick(i64),
    Notified(Result<(), String>),
    Enabled(bool),
    /// The default answer of a kind; `None` waits.
    Default(DecisionKind, Option<String>),
    Timeout(DecisionKind, Secs),
    Answered { session: String, decision: NodeId, result: Result<(), String> },
    /// A key for the active session's focused card.
    Key(Shortcut),
    Close,
}

/// The cards of one session; by node id, and ids only go up, so the first open card is the oldest.
#[derive(Default)]
struct Cards { view_only: bool, cards: BTreeMap<NodeId, Card> }

impl Cards {
    fn focused(&self) -> Option<NodeId> { if self.view_only { None } else { self.cards.values().find(|c| c.open()).map(|c| c.decision.id) } }
}

#[derive(Default)]
pub struct State {
    sessions: HashMap<String, Cards>,
    policy: UnattendedSettings,
    /// The window is in the background: new waiting cards raise a system notification.
    background: bool,
    notify_failed: bool,
}

pub const COMMANDS: &[Command] = &[
    Command::new("decisions.settings", "Unattended prompt settings", "Settings", |app, _| {
        crate::shell::show_screen(app, "decisions");
        Task::none()
    }),
    Command::new("decisions.unattended.on", "", "Settings", |app, _| update(app, Msg::Enabled(true)))
        .each(|app| if enabled(&app.decisions.policy) { vec![] } else { vec![(String::new(), "Unattended prompts: deny approvals and reject plans after 5 min".to_owned())] }),
    Command::new("decisions.unattended.off", "", "Settings", |app, _| update(app, Msg::Enabled(false)))
        .each(|app| if enabled(&app.decisions.policy) { vec![(String::new(), "Unattended prompts: wait for someone".to_owned())] } else { vec![] }),
];

fn own(msg: Msg) -> Message { Message::Decisions(msg) }

pub fn boot(app: &mut App) -> Task<Message> {
    app.decisions.policy = app.read_config(WHAT).map(|c| c.unattended).unwrap_or_default();
    Task::none()
}

fn enabled(policy: &UnattendedSettings) -> bool { KINDS.into_iter().any(|k| policy.for_kind(k).is_some()) }

fn policy_mut(p: &mut UnattendedSettings, kind: DecisionKind) -> &mut Option<DecisionDefault> {
    match kind {
        DecisionKind::Approval => &mut p.approval,
        DecisionKind::Question => &mut p.question,
        DecisionKind::Plan => &mut p.plan,
        DecisionKind::Form => &mut p.form,
    }
}

/// When the unattended answer of a waiting `card` is due: its own deadline, else the policy's timeout.
fn deadline(card: &Card, policy: &UnattendedSettings) -> Option<i64> {
    if !card.decision.is_waiting() || card.fired {
        return None;
    }
    let after = |d: &DecisionDefault| card.since.saturating_add(i64::try_from(d.timeout_secs.saturating_mul(1000)).unwrap_or(i64::MAX));
    card.own.as_ref().map(|(d, _)| *d).or_else(|| policy.for_kind(card.decision.kind).map(after))
}

/// The policy's answer to `d`; `None` when its kind waits or the configured answer doesn't fit.
fn policy_answer(policy: &UnattendedSettings, d: &Decision) -> Option<Answer> {
    let default = policy.for_kind(d.kind)?;
    let (value, refuses) = d.policy(&default.answer)?;
    let waited = refuses.then(|| format!("Nobody answered within {}", Secs(default.timeout_secs)));
    Some(Answer { values: vec![value], reason: default.reason.clone().or(waited), by: TIMEOUT_BY.to_owned() })
}

/// Brings card set `key` in line with `dom`; the decisions newly seen waiting.
fn sync_cards(app: &mut App, key: &str, dom: &Dom) -> Vec<Decision> {
    let now = loa_util::time::now_ms();
    let cards = &mut app.decisions.sessions.entry(key.to_owned()).or_default().cards;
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

/// Brings the cards of `session` in line with its DOM; notifies of new waiting cards while the window is in the background.
fn sync(app: &mut App, session: &SessionId) -> Task<Message> {
    let Some(dom) = app.live.get(session.as_str()).map(|s| s.dom.clone()) else { return Task::none() };
    let fresh = sync_cards(app, session.as_str(), &dom);
    if !app.decisions.background {
        return Task::none();
    }
    let title = dom.root().and_then(|r| r.str_attr(attr::TITLE)).unwrap_or("A session").to_owned();
    Task::batch(fresh.into_iter().map(|d| {
        let mut n = notify_rust::Notification::new();
        n.appname("loa").summary(&format!("{title} {}", card::notice(d.kind))).body(&d.summary());
        Task::perform(async move { show(n).await }, |r| own(Msg::Notified(r)))
    }))
}

async fn show(n: notify_rust::Notification) -> Result<(), String> {
    let failed = |e: &dyn fmt::Display| format!("system notification failed: {e}");
    #[cfg(all(unix, not(target_os = "macos")))]
    let shown = n.show_async().await.map(drop);
    #[cfg(any(windows, target_os = "macos"))]
    let shown = {
        let (sender, receiver) = futures::channel::oneshot::channel();
        std::thread::spawn(move || drop(sender.send(n.show().map(drop))));
        receiver.await.map_err(|e| failed(&e))?
    };
    shown.map_err(|e| failed(&e))
}

/// Brings the cards of a peer's session mirror in line with `dom`; `view_only` when this node may only watch.
pub fn sync_remote(app: &mut App, dom: &Dom, view_only: bool) {
    sync_cards(app, PEER, dom);
    if let Some(cards) = app.decisions.sessions.get_mut(PEER) {
        cards.view_only = view_only;
    }
}

/// The card of `decision` in the peer mirror synced by [`sync_remote`].
pub fn remote_card<'a>(app: &'a App, _dom: &'a Dom, decision: NodeId, view_only: bool) -> Element<'a, Message> {
    view_card(app, PEER, decision, view_only)
}

pub fn card<'a>(app: &'a App, session: &SessionId, node: NodeId) -> Element<'a, Message> { view_card(app, session.as_str(), node, false) }

fn view_card<'a>(app: &'a App, key: &str, node: NodeId, view_only: bool) -> Element<'a, Message> {
    let Some((cards, card)) = app.decisions.sessions.get(key).and_then(|s| Some((s, s.cards.get(&node)?))) else { return text("Decision no longer available").into() };
    let focused = app.live.is_active(key) && focused(app) && cards.focused() == Some(node);
    let t = tokens();
    let names = (app.services.node.key.as_str(), app.services.node.label.as_str());
    let cx = Cx { focused, view_only: view_only || cards.view_only, names, markdown: markdown::Settings::with_text_size(t.text(T::Body), t.palette()) };
    let key = key.to_owned();
    card.view(&cx).map(move |m| own(Msg::Card(key.clone(), m)))
}

/// Whether the active session has a card taking keys (none while a screen covers it).
pub fn focused(app: &App) -> bool {
    app.shell.screen.is_none() && app.live.active.as_ref().and_then(|id| app.decisions.sessions.get(id.as_str())).is_some_and(|s| s.focused().is_some())
}

pub fn dismiss(app: &mut App) -> Task<Message> { shortcut(app, Shortcut::Dismiss) }
fn shortcut(app: &mut App, key: Shortcut) -> Task<Message> {
    match app.live.active.as_ref().map(ToString::to_string) {
        Some(session) => update(app, Msg::Card(session, CardMsg::Shortcut(key))),
        None => Task::none(),
    }
}

/// Reopens a card whose answer was refused, with a notice.
pub fn answer_failed(app: &mut App, session: &str, decision: NodeId, error: Option<String>) {
    if let Some(card) = app.decisions.sessions.get_mut(session).and_then(|s| s.cards.get_mut(&decision)) {
        card.pending = false;
    }
    if let Some(error) = error {
        app.notify(format!("The answer wasn't taken: {error}"));
    }
}

/// Answers a local session's decision as its card would (peers driving this node call it too).
pub fn answer(app: &mut App, session: SessionId, decision: NodeId, answer: Answer) -> Task<Message> {
    let key = session.to_string();
    if key == PEER {
        return crate::settings::peers::answer_remote(app, decision, answer);
    }
    if let Some(card) = app.decisions.sessions.get_mut(&key).and_then(|s| s.cards.get_mut(&decision)) {
        card.pending = true;
    }
    match crate::tools::answer_card(app, &session, decision, &answer) {
        Some(Err(_)) => answer_failed(app, &key, decision, None),
        Some(Ok(())) => {}
        None => {
            let Some(open) = app.live.get(&key) else {
                answer_failed(app, &key, decision, None);
                return Task::none();
            };
            if loa_session::plan::is_app_plan(&open.dom, decision) {
                return crate::sessions::plan::answer_plan(app, session, decision, answer);
            }
            let Some(harness) = open.harness.clone() else {
                answer_failed(app, &key, decision, None);
                // A timeout in a session nobody runs isn't worth a notice.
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
        if let Err(error) = app.services.opener.open_url(uri) {
            app.notify(error.to_string());
        }
        return Task::none();
    }
    let Some(cards) = app.decisions.sessions.get_mut(&key) else { return Task::none() };
    if let CardMsg::ToggleDiff(id) = msg {
        if let Some(card) = cards.cards.get_mut(&id) {
            card.show_full = !card.show_full;
        }
        return Task::none();
    }
    let id = match &msg {
        CardMsg::Shortcut(_) => cards.focused(),
        CardMsg::Choose(id, _) | CardMsg::Submit(id) | CardMsg::Skip(id) | CardMsg::Text(id, _) | CardMsg::SubmitText(id) | CardMsg::EditPlan(id, _) | CardMsg::CancelEdit(id) | CardMsg::Field(id, ..) => {
            (!cards.view_only).then_some(*id)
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
    let mut policy = app.decisions.policy.clone();
    let timeout = KINDS.into_iter().find_map(|k| policy.for_kind(k).map(|d| d.timeout_secs)).unwrap_or(300);
    let fresh = |answer: &str| DecisionDefault { timeout_secs: timeout, answer: answer.to_owned(), reason: None };
    match msg {
        Msg::Card(key, msg) => return card_msg(app, key, msg),
        Msg::Key(key) => return shortcut(app, key),
        Msg::Close => app.shell.screen = None,
        Msg::Focused(focused) => app.decisions.background = !focused,
        Msg::Tick(now) => {
            let mut due = Vec::new();
            let policy = &app.decisions.policy;
            for (key, cards) in &mut app.decisions.sessions {
                for card in cards.cards.values_mut().filter(|c| deadline(c, policy).is_some_and(|d| d <= now)) {
                    card.fired = true;
                    // A hand-edited default that doesn't fit leaves it waiting for someone.
                    if let Some(answer) = card.own.as_ref().map(|(_, a)| a.clone()).or_else(|| policy_answer(policy, &card.decision)) {
                        card.pending |= card.open();
                        due.push((SessionId::from(key.as_str()), card.decision.id, answer));
                    }
                }
            }
            return Task::batch(due.into_iter().map(|(session, decision, a)| answer(app, session, decision, a)).collect::<Vec<_>>());
        }
        Msg::Notified(Err(error)) if !app.decisions.notify_failed => {
            app.decisions.notify_failed = true;
            app.notify(format!("System notifications are unavailable: {error}"));
        }
        Msg::Notified(_) => {}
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
    if policy != app.decisions.policy {
        app.decisions.policy = policy.clone();
        app.edit_config(WHAT, |config| config.unattended = policy);
    }
    Task::none()
}

pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    match change {
        Change::Activated(Some(id)) | Change::Loaded(id) => sync(app, id),
        Change::Patch(id, patch) => {
            let touches = match &patch.op {
                Op::Insert { kind, .. } => *kind == ElementKind::Decision,
                Op::Set { .. } => app.live.get(id.as_str()).and_then(|s| s.dom.get(patch.node)).is_some_and(|n| n.kind == ElementKind::Decision),
                Op::Remove => true,
                Op::Append { .. } => false,
            };
            if touches { sync(app, id) } else { Task::none() }
        }
        Change::Closed(id) => {
            app.decisions.sessions.remove(id.as_str());
            Task::none()
        }
        _ => Task::none(),
    }
}

/// Window focus always; number keys and Enter while a card takes keys (Esc is the app's); a clock while a timeout is pending.
pub fn subscription(app: &App) -> Subscription<Message> {
    let focus = event::listen_with(|event, _, _| match event {
        iced::Event::Window(window::Event::Focused) => Some(own(Msg::Focused(true))),
        iced::Event::Window(window::Event::Unfocused) => Some(own(Msg::Focused(false))),
        _ => None,
    });
    let keys = if focused(app) { keyboard::listen().filter_map(|e| key_shortcut(&e).map(|k| own(Msg::Key(k)))) } else { Subscription::none() };
    let policy = &app.decisions.policy;
    let pending = app.decisions.sessions.values().flat_map(|s| s.cards.values()).any(|c| deadline(c, policy).is_some());
    let clock = if pending { time::every(TICK).map(|_| own(Msg::Tick(loa_util::time::now_ms()))) } else { Subscription::none() };
    Subscription::batch([focus, keys, clock])
}

/// Digits 1–9 and Enter without Ctrl, Alt or Logo.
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

/// A timeout shown as "30 s", "2 min".
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Secs(pub u64);

impl fmt::Display for Secs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { if self.0 >= 60 && self.0.is_multiple_of(60) { write!(f, "{} min", self.0 / 60) } else { write!(f, "{} s", self.0) } }
}

/// A default answer in the settings' pick list; `None` waits.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Preset(Option<String>, &'static str);

impl fmt::Display for Preset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(self.1) }
}

pub fn view_screen(app: &App) -> Element<'_, Message> {
    let waiting = app.decisions.sessions.iter().filter(|(k, _)| k.as_str() != PEER).flat_map(|(_, s)| s.cards.values()).filter(|c| c.decision.is_waiting()).count();
    let waiting = match waiting {
        0 => "No prompt is waiting.".to_owned(),
        1 => "1 prompt is waiting.".to_owned(),
        n => format!("{n} prompts are waiting."),
    };
    let policy = &app.decisions.policy;
    let header = section_header("Unattended prompts", [text_button("Done", ButtonKind::Secondary, Some(own(Msg::Close)))]);
    let toggle = row![text("Answer waiting prompts after a timeout").size(ts(T::Label)).width(Fill), toggler(enabled(policy)).on_toggle(|on| own(Msg::Enabled(on))).size(ts(T::Heading))];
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
        input.size(ts(T::Label)).padding([sp(Sp::Xs), sp(Sp::S)]).style(kit::input).width(control_w).into()
    } else {
        let choices: Vec<Preset> = std::iter::once(Preset(None, "Wait for someone")).chain(presets.into_iter().map(|(a, l)| Preset(Some(a.to_owned()), l))).collect();
        let selected = default.map(|d| d.answer.as_str());
        let current = choices.iter().find(|c| c.0.as_deref() == selected).cloned().unwrap_or(Preset(selected.map(str::to_owned), "Value from the config file"));
        pick_list(choices, Some(current), move |c: Preset| own(Msg::Default(kind, c.0))).text_size(ts(T::Label)).style(kit::pick).width(control_w).into()
    };
    let timeout: Element<'_, Message> = match default {
        Some(d) => {
            let mut options: Vec<Secs> = TIMEOUTS.map(Secs).to_vec();
            if !TIMEOUTS.contains(&d.timeout_secs) {
                options.push(Secs(d.timeout_secs));
            }
            pick_list(options, Some(Secs(d.timeout_secs)), move |t| own(Msg::Timeout(kind, t))).text_size(ts(T::Label)).style(kit::pick).width(timeout_w).into()
        }
        None => space().width(timeout_w).into(),
    };
    row![text(card::settings_label(kind)).size(ts(T::Label)).width(Fill), control, timeout].spacing(sp(Sp::M)).align_y(Vertical::Center).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_cards_answer_by_key_and_the_policy_toggles_and_saves() {
        let mut test = App::test("fake");
        test.session("hello");
        test.prompt("ask");
        test.until("the approval card takes keys", focused);
        test.send(own(Msg::Key(Shortcut::Pick(0))));
        test.send(own(Msg::Key(Shortcut::Confirm)));
        let answered = |app: &App| app.live.active().is_some_and(|s| s.dom.iter().any(|n| n.kind == ElementKind::Decision && n.str_attr(attr::STATUS) == Some("answered")));
        test.until("the approval is answered", |app| !focused(app) && answered(app));
        for (command, on) in [("decisions.unattended.on", true), ("decisions.unattended.off", false)] {
            test.command(command);
            assert_eq!(enabled(&test.app.decisions.policy), on);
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
}
