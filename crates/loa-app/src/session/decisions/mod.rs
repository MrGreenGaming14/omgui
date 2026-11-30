//! Decision cards of one session: approval, question, plan review and form, with their unattended timeouts.

mod card;
mod form;
pub mod unattended;

pub use card::FieldInput;
pub use unattended::Unattended;

use card::{Card, CardCtx, Decision, Reply, kind_for};
use iced::keyboard::{self, key};
use iced::widget::{markdown, text_editor};
use iced::{Element, Task, Theme};
use loa_contracts::harness::Answer;
use loa_core::{DecisionKind, Dom, NodeId, attr};
use crate::adapters::notifier::Notice;
use crate::kit::theme::{TextRole, TokenSet, for_theme, generation, tokens};
use std::collections::BTreeMap;

/// What the cards of one session ask the app to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Intent {
    /// Pass to the harness; the card stays locked until the DOM records it or the answer fails.
    Answer { decision: NodeId, answer: Answer },
    OpenLink(String),
}

/// `by` of an answer applied because an unattended timeout passed.
pub const TIMEOUT_BY: &str = "timeout";

/// Who looks at the cards: `by` is recorded on answers; view-only peers can't answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Viewer {
    pub by: String,
    pub view_only: bool,
}

/// A keyboard shortcut for the focused card: digit `n` picks option `n - 1`, Enter confirms, Esc skips, denies or rejects.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Shortcut {
    Pick(usize),
    Confirm,
    Dismiss,
}

/// Maps a key press to a card shortcut; presses with Ctrl, Alt or Logo are left to the app.
pub fn shortcut(event: &keyboard::Event) -> Option<Shortcut> {
    let keyboard::Event::KeyPressed { key, modifiers, .. } = event else { return None };
    if modifiers.control() || modifiers.alt() || modifiers.logo() {
        return None;
    }
    match key.as_ref() {
        keyboard::Key::Named(key::Named::Enter) => Some(Shortcut::Confirm),
        keyboard::Key::Named(key::Named::Escape) => Some(Shortcut::Dismiss),
        keyboard::Key::Character(c) => c.parse::<usize>().ok().filter(|n| (1..=9).contains(n)).map(|n| Shortcut::Pick(n - 1)),
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub enum Message {
    /// Click on option `n` of a card.
    Choose(NodeId, usize),
    /// Submit button: multi choice, form, edited plan.
    Submit(NodeId),
    Skip(NodeId),
    /// Deny reason, reject feedback or typed answer edited.
    Text(NodeId, String),
    /// Enter in that text field.
    SubmitText(NodeId),
    EditPlan(NodeId, text_editor::Action),
    CancelEdit(NodeId),
    Field(NodeId, usize, FieldInput),
    Shortcut(Shortcut),
    Link(markdown::Uri),
    /// Expands or collapses the whole diff of an approval card.
    ToggleDiff(NodeId),
}

/// The decision cards of one session.
pub struct State {
    viewer: Viewer,
    /// Plan markdown settings of one token generation; rebuilt when it changes.
    markdown: std::cell::Cell<(u64, markdown::Settings)>,
    /// By node id; ids only go up, so the first open card is the oldest.
    cards: BTreeMap<NodeId, Card>,
    local_name: Option<String>,
}

fn markdown_settings(t: &TokenSet) -> markdown::Settings { markdown::Settings::with_text_size(t.text(TextRole::Body), t.palette()) }

impl State {
    pub fn new(viewer: Viewer, theme: &Theme) -> Self { Self { viewer, markdown: (generation(), markdown_settings(&for_theme(theme))).into(), cards: BTreeMap::new(), local_name: None } }
    pub fn set_viewer(&mut self, viewer: Viewer) { self.viewer = viewer }
    /// The local node's host name, shown on its answers instead of its key.
    pub fn set_local_name(&mut self, name: Option<String>) { self.local_name = name }
    pub fn set_theme(&mut self, theme: &Theme) { self.markdown.set((generation(), markdown_settings(&for_theme(theme)))) }

    fn cx(&self, decision: NodeId) -> CardCtx<'_> {
        let (g, mut settings) = self.markdown.get();
        if g != generation() {
            settings = markdown_settings(&tokens());
            self.markdown.set((generation(), settings));
        }
        CardCtx { focused: self.focused() == Some(decision), view_only: self.viewer.view_only, markdown: settings, names: (&self.viewer.by, self.local_name.as_deref()) }
    }

    /// Brings the cards in line with the DOM, keeping what was typed into waiting cards; a notice per decision seen waiting for the first time.
    pub fn sync(&mut self, dom: &Dom) -> Vec<Notice> {
        let (now, root) = (loa_util::time::now_ms(), dom.root());
        let mut notices = Vec::new();
        let mut seen = Vec::new();
        for decision in dom.iter().filter_map(|node| Decision::from_node(dom, node)) {
            seen.push(decision.id);
            match self.cards.get_mut(&decision.id) {
                Some(card) => card.refresh(decision),
                None => {
                    if let Some((root, session)) = root.and_then(|r| Some((r, r.str_attr(attr::ID)?))).filter(|_| decision.is_waiting()) {
                        let title = root.str_attr(attr::TITLE).map(str::to_owned);
                        let heading = format!("{} {}", title.as_deref().unwrap_or("A session"), kind_for(decision.kind).notice());
                        notices.push(Notice { session: session.to_owned(), session_title: title, decision: decision.id, kind: decision.kind, heading, summary: summary(&decision) });
                    }
                    self.cards.insert(decision.id, Card::new(decision, now));
                }
            }
        }
        self.cards.retain(|id, _| seen.contains(id));
        notices
    }

    /// Reopens a card whose answer the harness refused.
    pub fn answer_failed(&mut self, decision: NodeId) { self.cards.get_mut(&decision).into_iter().for_each(|c| c.pending = false) }

    /// The card that takes shortcuts: the oldest one waiting for the local user.
    pub fn focused(&self) -> Option<NodeId> {
        if self.viewer.view_only { None } else { self.cards.values().find(|c| c.open()).map(|c| c.decision.id) }
    }

    pub fn waiting(&self) -> usize { self.cards.values().filter(|c| c.decision.is_waiting()).count() }

    /// The earliest unattended timeout still to fire under `policy`.
    pub fn next_deadline(&self, policy: &Unattended) -> Option<i64> { self.cards.values().filter_map(|c| deadline(c, policy)).min() }

    /// Default answers whose timeout passed at `now`, each decision once; their cards lock until the DOM records them.
    pub fn expire(&mut self, now: i64, policy: &Unattended) -> Vec<(NodeId, Answer)> {
        let mut due = Vec::new();
        for card in self.cards.values_mut() {
            if deadline(card, policy).is_none_or(|d| d > now) {
                continue;
            }
            card.fired = true;
            // A hand-edited default that doesn't fit leaves it waiting for someone.
            if let Some(answer) = card.own.as_ref().map(|(_, a)| a.clone()).or_else(|| policy.answer(&card.decision, TIMEOUT_BY)) {
                card.pending |= card.open();
                due.push((card.decision.id, answer));
            }
        }
        due
    }

    pub fn update(&mut self, message: Message) -> (Task<Message>, Option<Intent>) {
        let id = match &message {
            Message::Link(uri) => return (Task::none(), Some(Intent::OpenLink(uri.clone()))),
            Message::ToggleDiff(id) => {
                if let Some(card) = self.cards.get_mut(id) {
                    card.show_full = !card.show_full;
                }
                return (Task::none(), None);
            }
            Message::Shortcut(_) => self.focused(),
            Message::Choose(id, _) | Message::Submit(id) | Message::Skip(id) | Message::Text(id, _) | Message::SubmitText(id) | Message::EditPlan(id, _) | Message::CancelEdit(id) | Message::Field(id, ..) => {
                (!self.viewer.view_only).then_some(*id)
            }
        };
        let Some((id, card)) = id.and_then(|id| Some((id, self.cards.get_mut(&id).filter(|c| c.open())?))) else { return (Task::none(), None) };
        let kind = card.kind();
        let reply = match message {
            Message::Shortcut(Shortcut::Pick(index)) => {
                card.pick(index);
                None
            }
            Message::Shortcut(Shortcut::Confirm) | Message::Submit(_) => kind.confirm(card),
            Message::Shortcut(Shortcut::Dismiss) | Message::Skip(_) => kind.dismiss(card),
            Message::Choose(_, index) => card.choose(index),
            Message::SubmitText(_) => kind.submit_text(card),
            Message::Text(_, text) => {
                card.text = text;
                None
            }
            Message::EditPlan(_, action) => {
                if let Some(editor) = &mut card.editor {
                    editor.perform(action);
                }
                None
            }
            Message::CancelEdit(_) => {
                card.editor = None;
                None
            }
            Message::Field(_, index, input) => {
                card.set_field(index, input);
                None
            }
            Message::Link(_) | Message::ToggleDiff(_) => None,
        };
        let Some(Reply { values, reason }) = reply else { return (Task::none(), None) };
        card.pending = true;
        (Task::none(), Some(Intent::Answer { decision: id, answer: Answer { values, reason, by: self.viewer.by.clone() } }))
    }

    /// The card of one decision, for the transcript to place inline.
    pub fn view_card(&self, decision: NodeId) -> Option<Element<'_, Message>> { Some(self.cards.get(&decision)?.view(&self.cx(decision))) }
}

/// When the unattended answer of a waiting `card` is due: its own deadline, else the policy's timeout after it began waiting.
fn deadline(card: &Card, policy: &Unattended) -> Option<i64> {
    if !card.decision.is_waiting() || card.fired {
        return None;
    }
    card.own.as_ref().map(|(d, _)| *d).or_else(|| policy.timeout_ms(card.decision.kind).map(|t| card.since.saturating_add(t)))
}

/// One line about what `d` asks: tool or title, then the first line of its body.
fn summary(d: &Decision) -> String {
    let first = d.body.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let lead = match (d.kind, &d.tool) {
        (DecisionKind::Approval, Some(tool)) => Some(tool),
        _ => d.title.as_ref(),
    };
    match lead {
        Some(lead) if first.is_empty() => lead.clone(),
        Some(lead) => format!("{lead}: {first}"),
        None => first.to_owned(),
    }
}
