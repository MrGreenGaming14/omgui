//! One decision card: the `<decision>` it shows, its input state and view, with per-kind behaviour in [`CardKind`].

use super::form::{FieldType, FieldValue, Form};
use super::{Message, TIMEOUT_BY};
use iced::alignment::Vertical;
use iced::widget::{button, checkbox, column, container, markdown, pick_list, row, text, text_editor, text_input};
use iced::{Element, Fill, Font};
use loa_contracts::harness::Answer;
use loa_core::{DecisionKind, DecisionStatus, Dom, ElementKind, Node, NodeId, answer, attr};
use crate::kit::icons::{Icon, icon};
use crate::kit::style::{self as kit, ButtonKind, Surface, Tone};
use crate::kit::theme::{ColorRole as C, SpaceRole as Sp, TextRole as T, sp, text_size as ts};
use crate::panel::diff::{FileDiff, Tag, parse_unified};

/// One `<decision>` node as plain data.
#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    pub id: NodeId,
    pub kind: DecisionKind,
    /// Waiting unless the node says otherwise.
    pub status: DecisionStatus,
    pub title: Option<String>,
    /// Command or diff preview, question, plan markdown.
    pub body: String,
    pub options: Vec<String>,
    pub multi: bool,
    pub answer: Vec<String>,
    pub by: Option<String>,
    pub reason: Option<String>,
    /// Form: JSON Schema of the fields.
    pub fields: Option<String>,
    /// Answer applied once `timeout_ms` passes unanswered.
    pub default: Vec<String>,
    pub timeout_ms: Option<i64>,
    pub created: Option<i64>,
    /// Tool of the `<call>` named by `call`, else of the enclosing `<call>`.
    pub tool: Option<String>,
    /// `harness` of the node or its nearest ancestor that has one.
    pub harness: Option<String>,
}

impl Decision {
    /// Reads `node`; `None` when it is not a `<decision>` of a known kind.
    pub fn from_node(dom: &Dom, node: &Node) -> Option<Self> {
        if node.kind != ElementKind::Decision {
            return None;
        }
        let strings = |name: &str| -> Vec<String> { node.attr(name).map(|v| v.str_items().map(str::to_owned).collect()).unwrap_or_default() };
        let text = |name: &str| node.str_attr(name).map(str::to_owned);
        let named = node.int_attr(attr::CALL).and_then(|id| dom.get(NodeId(u64::try_from(id).ok()?))).filter(|n| n.kind == ElementKind::Call);
        let call = named.or_else(|| dom.ancestors(node.id).find(|n| n.kind == ElementKind::Call));
        Some(Self {
            id: node.id,
            kind: node.str_attr(attr::KIND).and_then(DecisionKind::parse)?,
            status: node.str_attr(attr::STATUS).and_then(DecisionStatus::parse).unwrap_or(DecisionStatus::Waiting),
            title: text(attr::TITLE),
            body: node.text.clone(),
            options: strings(attr::OPTIONS),
            multi: node.bool_attr(attr::MULTI).unwrap_or(false),
            answer: strings(attr::ANSWER),
            by: text(attr::BY),
            reason: text(attr::REASON),
            fields: text(attr::FIELDS),
            default: strings(attr::DEFAULT),
            timeout_ms: node.int_attr(attr::TIMEOUT_MS),
            created: node.int_attr(attr::CREATED),
            tool: call.and_then(|c| c.str_attr(attr::TOOL)).map(str::to_owned),
            harness: text(attr::HARNESS).or_else(|| dom.ancestors(node.id).find_map(|n| n.str_attr(attr::HARNESS)).map(str::to_owned)),
        })
    }

    pub fn is_waiting(&self) -> bool { self.status == DecisionStatus::Waiting }

    fn allows_session(&self) -> bool { self.options.iter().any(|o| o == answer::ALLOW_SESSION) }

    /// Approval buttons, in shortcut order: "Allow for this session" only when the decision offers it.
    fn approval_choices(&self) -> Vec<Choice> { APPROVALS.into_iter().filter(|c| self.allows_session() || c.answer != answer::ALLOW_SESSION).collect() }

    /// The decision's own default as an answer by `by`, when it is valid for the kind.
    pub fn default_answer(&self, by: &str) -> Option<Answer> {
        kind_for(self.kind).default_values(self).map(|values| Answer { values, reason: None, by: by.to_owned() })
    }
}

/// A fixed answer of a card: the wire answer, its button label and how an answered card reads.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct Choice {
    answer: &'static str,
    label: &'static str,
    past: &'static str,
}

const APPROVALS: [Choice; 3] = [
    Choice { answer: answer::ALLOW_ONCE, label: "Allow once", past: "Allowed" },
    Choice { answer: answer::ALLOW_SESSION, label: "Allow for this session", past: "Allowed for this session" },
    Choice { answer: answer::DENY, label: "Deny", past: "Denied" },
];
const PLANS: [Choice; 3] = [
    Choice { answer: answer::APPROVE, label: "Approve", past: "Approved" },
    Choice { answer: answer::EDIT, label: "Edit", past: "Approved with edits" },
    Choice { answer: answer::REJECT, label: "Reject", past: "Rejected" },
];

fn find(choices: &[Choice], value: &str) -> Option<Choice> { choices.iter().copied().find(|c| c.answer == value) }

/// Values and reason of an answer, before the answering user is added.
#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub values: Vec<String>,
    pub reason: Option<String>,
}

fn reply(value: impl Into<String>, reason: Option<String>) -> Option<Reply> { Some(Reply { values: vec![value.into()], reason }) }

/// What the user typed or picked into a form field; `Toggle(n)` flips option `n` of a multi field.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldInput {
    Text(String),
    Bool(bool),
    Choice(usize),
    Toggle(usize),
}

pub struct Card {
    pub decision: Decision,
    /// Answered locally, waiting for the DOM to record it.
    pub pending: bool,
    /// Option highlighted by a number key, confirmed by Enter.
    pub selected: Option<usize>,
    /// Multi choice questions: which options are ticked.
    pub picked: Vec<bool>,
    /// Deny reason, reject feedback or the typed answer.
    pub text: String,
    plan: Vec<markdown::Item>,
    pub editor: Option<text_editor::Content>,
    pub form: Option<Result<Form, String>>,
    /// The approval body as a unified diff, with its line count.
    diff: Option<(Vec<FileDiff>, usize)>,
    /// An approval diff longer than [`PREVIEW_LINES`] is shown in full.
    pub show_full: bool,
    /// Unix ms the wait started: `created`, else when first seen.
    pub since: i64,
    /// The decision's own valid default and deadline; wins over the unattended policy.
    pub own: Option<(i64, Answer)>,
    /// Its unattended answer went out.
    pub fired: bool,
}

/// Lines of a diff shown before the rest waits behind a button.
const PREVIEW_LINES: usize = 300;

/// How a card is drawn.
pub struct CardCtx<'a> {
    pub focused: bool,
    pub view_only: bool,
    pub markdown: markdown::Settings,
    /// The viewer's key and the local node's name, for "answered by".
    pub names: (&'a str, Option<&'a str>),
}

impl Card {
    pub fn new(decision: Decision, now: i64) -> Self {
        let since = decision.created.unwrap_or(now);
        let own = decision.timeout_ms.zip(decision.default_answer(TIMEOUT_BY)).map(|(t, a)| (since.saturating_add(t), a));
        let mut card = Self {
            decision, pending: false, selected: None, picked: Vec::new(), text: String::new(), plan: Vec::new(), editor: None, form: None, diff: None,
            show_full: false, since, own, fired: false,
        };
        card.parse(true, true, true);
        card
    }

    fn parse(&mut self, body: bool, fields: bool, options: bool) {
        let d = &self.decision;
        if body {
            self.plan = if d.kind == DecisionKind::Plan { markdown::parse(&d.body).collect() } else { Vec::new() };
            self.diff = (d.kind == DecisionKind::Approval).then(|| parse_diff(&d.body)).flatten().map(|files| (files, d.body.lines().count()));
        }
        if fields {
            self.form = d.fields.as_deref().filter(|_| d.kind == DecisionKind::Form).map(Form::parse);
        }
        if options {
            (self.picked, self.selected) = (vec![false; d.options.len()], None);
        }
        if !d.is_waiting() {
            (self.pending, self.editor) = (false, None);
        }
    }

    /// Takes the latest DOM state, keeping what the user entered while it waits.
    pub fn refresh(&mut self, decision: Decision) {
        if decision == self.decision {
            return;
        }
        let old = std::mem::replace(&mut self.decision, decision);
        let d = &self.decision;
        self.parse(old.body != d.body, old.fields != d.fields, old.options != d.options);
    }

    /// Can take input from the local user.
    pub fn open(&self) -> bool { self.decision.is_waiting() && !self.pending }
    pub fn kind(&self) -> &'static dyn CardKind { kind_for(self.decision.kind) }

    /// Number key: highlight option `index` (tick it on a multi choice question).
    pub fn pick(&mut self, index: usize) {
        if index < self.kind().options(self) {
            if self.decision.multi && self.decision.kind == DecisionKind::Question {
                self.picked[index] = !self.picked[index];
            }
            self.selected = Some(index);
        }
    }

    pub fn choose(&mut self, index: usize) -> Option<Reply> { if index < self.kind().options(self) { self.kind().choose(self, index) } else { None } }

    pub fn set_field(&mut self, index: usize, input: FieldInput) {
        if let Some(Ok(form)) = &mut self.form {
            match input {
                FieldInput::Text(t) => form.set(index, FieldValue::Text(t)),
                FieldInput::Bool(b) => form.set(index, FieldValue::Bool(b)),
                FieldInput::Choice(i) => form.set(index, FieldValue::Choice(Some(i))),
                FieldInput::Toggle(option) => form.toggle(index, option),
            }
        }
    }

    fn reason(&self) -> Option<String> { Some(self.text.trim()).filter(|t| !t.is_empty()).map(str::to_owned) }

    pub fn view<'a>(&'a self, cx: &CardCtx) -> Element<'a, Message> {
        let d = &self.decision;
        let (glyph, label) = self.kind().header(d);
        let who = d.harness.as_deref().unwrap_or("The agent");
        let accent = |s: String| text(s).size(ts(T::Body)).style(kit::text(Tone::Accent));
        let mut head = row![icon(glyph, ts(T::Body)), accent(format!("{who} {label}"))].push(d.tool.clone().map(accent));
        // An approval naming its tool says nothing more; other headers show the title.
        if !(d.kind == DecisionKind::Approval && d.tool.is_some()) {
            head = head.push(d.title.as_deref().map(|t| text(t).size(ts(T::Label)).style(kit::text(Tone::Muted))));
        }
        let active = self.open() && !cx.view_only;
        let body = column![head.spacing(sp(Sp::S)).align_y(Vertical::Center), self.kind().body(self, active, cx)].push(self.footer(cx)).spacing(sp(Sp::M));
        container(body).padding(sp(Sp::M)).width(Fill).style(kit::container(if cx.focused { Surface::Attention } else { Surface::Card })).into()
    }

    /// Status line: who answered, why it closed, or why it can't be clicked.
    fn footer<'a>(&'a self, cx: &CardCtx) -> Option<Element<'a, Message>> {
        let d = &self.decision;
        let (local, name) = cx.names;
        let by = |prefix: &str| match d.by.as_deref() {
            Some(TIMEOUT_BY) => format!("{prefix} by timeout (default answer)"),
            Some(by) => format!("{prefix} by {}", node_name(by, local, name)),
            None => prefix.to_owned(),
        };
        let summary = match (d.kind, d.answer.as_slice()) {
            (_, []) => "Skipped".to_owned(),
            (DecisionKind::Approval, [a]) if let Some(c) = find(&APPROVALS, a) => c.past.to_owned(),
            (DecisionKind::Plan, [a]) if let Some(c) = find(&PLANS, a) => c.past.to_owned(),
            (_, values) => values.join(", "),
        };
        let (status, tone) = match d.status {
            DecisionStatus::Waiting if self.pending => ("Sending answer…".to_owned(), Tone::Muted),
            DecisionStatus::Waiting if cx.view_only => ("View only: you can't answer this prompt".to_owned(), Tone::Muted),
            DecisionStatus::Waiting => return None,
            DecisionStatus::Answered => (by(&summary), d.answer.first().map_or(Tone::Muted, |a| self.kind().outcome(a))),
            DecisionStatus::Expired => (by("Expired"), Tone::Muted),
            DecisionStatus::Cancelled => ("Cancelled".to_owned(), Tone::Muted),
        };
        let mut footer = column![text(status).size(ts(T::Body)).style(kit::text(tone))].spacing(sp(Sp::S));
        if d.status == DecisionStatus::Answered {
            if let (DecisionKind::Form, [json]) = (d.kind, d.answer.as_slice()) {
                footer = footer.push(text(json).size(ts(T::Label)).font(Font::MONOSPACE));
            }
            let edited = d.kind == DecisionKind::Plan && d.answer.first().map(String::as_str) == Some(answer::EDIT);
            footer = footer.push(d.reason.as_deref().map(|r| text(r).size(ts(T::Label)).style(kit::text(Tone::Muted)).font(if edited { Font::MONOSPACE } else { Font::DEFAULT })));
        }
        Some(footer.into())
    }
}

/// How `by` reads on a card: the local node's key as `local_name`, other node keys (long alphanumeric ids) as their first 8 characters, anything else as is.
fn node_name<'a>(by: &'a str, local: &str, local_name: Option<&'a str>) -> &'a str {
    match local_name.filter(|name| !name.is_empty() && by == local) {
        Some(name) => name,
        None if by.len() >= 32 && by.bytes().all(|b| b.is_ascii_alphanumeric()) => &by[..8],
        None => by,
    }
}

/// Per-kind card behaviour.
pub trait CardKind: Sync {
    /// Header icon and what the agent wants, after its name: "wants to run".
    fn header(&self, d: &Decision) -> (Icon, &'static str);
    /// The system notification's tail: "needs approval".
    fn notice(&self) -> &'static str;
    /// The unattended settings row: "Approvals".
    fn settings_label(&self) -> &'static str;
    /// Options number keys address.
    fn options(&self, c: &Card) -> usize;
    /// A click on option `index < options`.
    fn choose(&self, c: &mut Card, index: usize) -> Option<Reply>;
    /// Enter, or the submit button.
    fn confirm(&self, c: &mut Card) -> Option<Reply>;
    /// Esc: deny, reject (or leave plan editing), skip.
    fn dismiss(&self, c: &mut Card) -> Option<Reply>;
    /// Enter in the card's text field.
    fn submit_text(&self, c: &mut Card) -> Option<Reply>;
    fn body<'a>(&self, c: &'a Card, active: bool, cx: &CardCtx) -> Element<'a, Message>;
    /// The decision's own default values when they are a valid answer.
    fn default_values(&self, d: &Decision) -> Option<Vec<String>>;
    /// Tone of an answered card's status line, by its first value.
    fn outcome(&self, _first: &str) -> Tone { Tone::Normal }
    /// The answer the unattended policy's `configured` value gives `d`, and whether it refuses.
    fn policy(&self, d: &Decision, configured: &str) -> Option<(String, bool)>;
    /// Answers the unattended settings offer, as `(answer, label)`; empty takes typed text.
    fn presets(&self) -> Vec<(&'static str, &'static str)>;
}

pub fn kind_for(kind: DecisionKind) -> &'static dyn CardKind {
    match kind {
        DecisionKind::Approval => &Approval,
        DecisionKind::Question => &Question,
        DecisionKind::Plan => &Plan,
        DecisionKind::Form => &FormCard,
    }
}

fn text_field<'a>(c: &'a Card, placeholder: &'a str, active: bool) -> Element<'a, Message> {
    let id = c.decision.id;
    let input = text_input(placeholder, &c.text).size(ts(T::Label)).padding([sp(Sp::S), sp(Sp::M)]).style(kit::input);
    input.on_input_maybe(active.then_some(move |t| Message::Text(id, t))).on_submit_maybe(active.then_some(Message::SubmitText(id))).into()
}

/// A card button; `primary` is the answer the card leans toward.
fn action<'a>(label: &'a str, on: Option<Message>, primary: bool) -> button::Button<'a, Message> {
    let kind = if primary { ButtonKind::Accent } else { ButtonKind::Secondary };
    button(text(label).size(ts(T::Label))).padding([sp(Sp::Xs), sp(Sp::M)]).style(kit::button(kind)).on_press_maybe(on)
}

/// A numbered option button; the one a number key highlighted is marked.
fn option<'a>(c: &Card, i: usize, label: &'a str, active: bool, primary: bool) -> Element<'a, Message> {
    let content = row![text(i + 1).font(Font::MONOSPACE).size(ts(T::Caption)), text(label).size(ts(T::Label))].spacing(sp(Sp::S)).align_y(Vertical::Center);
    let kind = if primary { ButtonKind::Accent } else if c.selected == Some(i) { ButtonKind::Tab { active: true } } else { ButtonKind::Secondary };
    button(content).padding([sp(Sp::Xs), sp(Sp::M)]).style(kit::button(kind)).on_press_maybe(active.then_some(Message::Choose(c.decision.id, i))).into()
}

fn choices<'a>(c: &Card, list: &[Choice], active: bool, primary: impl Fn(&Choice) -> bool) -> Element<'a, Message> {
    row(list.iter().enumerate().map(|(i, k)| option(c, i, k.label, active, primary(k)))).spacing(sp(Sp::S)).into()
}

fn on(c: &Card, active: bool, message: fn(NodeId) -> Message) -> Option<Message> { active.then(|| message(c.decision.id)) }

struct Approval;
impl Approval {
    fn reply(c: &Card, choice: Choice) -> Option<Reply> { reply(choice.answer, if choice.answer == answer::DENY { c.reason() } else { None }) }
    fn deny(c: &Card) -> Option<Reply> { Self::reply(c, APPROVALS[2]) }

    /// `value` as an approval this decision offers: "allow for this session" falls back to "allow once".
    fn resolve(d: &Decision, value: &str) -> Option<Choice> {
        let choice = find(&APPROVALS, value)?;
        Some(if choice.answer == answer::ALLOW_SESSION && !d.allows_session() { APPROVALS[0] } else { choice })
    }
}
impl CardKind for Approval {
    fn header(&self, d: &Decision) -> (Icon, &'static str) { (Icon::TriangleAlert, if d.tool.is_some() { "wants to run" } else { "needs approval" }) }
    fn notice(&self) -> &'static str { "needs approval" }
    fn settings_label(&self) -> &'static str { "Approvals" }
    fn options(&self, c: &Card) -> usize { c.decision.approval_choices().len() }
    fn choose(&self, c: &mut Card, i: usize) -> Option<Reply> { Self::reply(c, *c.decision.approval_choices().get(i)?) }
    fn confirm(&self, c: &mut Card) -> Option<Reply> { Self::reply(c, *c.decision.approval_choices().get(c.selected?)?) }
    fn dismiss(&self, c: &mut Card) -> Option<Reply> { Self::deny(c) }
    fn submit_text(&self, c: &mut Card) -> Option<Reply> { Self::deny(c) }
    fn body<'a>(&self, c: &'a Card, active: bool, _: &CardCtx) -> Element<'a, Message> {
        let preview: Element<'a, Message> = match &c.diff {
            Some((files, lines)) => {
                let toggle = (*lines > PREVIEW_LINES).then(|| {
                    let label = if c.show_full { "Show fewer lines".to_owned() } else { format!("Show all {lines} lines") };
                    button(text(label).size(ts(T::Label))).style(kit::button(ButtonKind::Ghost)).on_press(Message::ToggleDiff(c.decision.id))
                });
                column![diff_view(files, c.show_full)].push(toggle).spacing(sp(Sp::S)).into()
            }
            None => container(text(&c.decision.body).size(ts(T::Label)).font(Font::MONOSPACE)).padding([sp(Sp::Xs), sp(Sp::S)]).width(Fill).style(kit::container(Surface::Raised)).into(),
        };
        let primary = |k: &Choice| k.answer != answer::DENY;
        let waiting = c.decision.is_waiting().then(|| column![choices(c, &c.decision.approval_choices(), active, primary), text_field(c, "Reason for denying (optional)", active)].spacing(sp(Sp::M)));
        column![preview].push(waiting).spacing(sp(Sp::M)).into()
    }
    fn default_values(&self, d: &Decision) -> Option<Vec<String>> {
        let [a] = d.default.as_slice() else { return None };
        Some(vec![Self::resolve(d, a)?.answer.to_owned()])
    }
    fn outcome(&self, first: &str) -> Tone {
        match find(&APPROVALS, first) {
            Some(c) if c.answer == answer::DENY => Tone::Danger,
            Some(_) => Tone::Ok,
            None => Tone::Normal,
        }
    }
    fn policy(&self, d: &Decision, configured: &str) -> Option<(String, bool)> { Self::resolve(d, configured).map(|c| (c.answer.to_owned(), c.answer == answer::DENY)) }
    fn presets(&self) -> Vec<(&'static str, &'static str)> { APPROVALS.iter().rev().map(|c| (c.answer, c.label)).collect() }
}

struct Question;
impl Question {
    fn typed(c: &Card) -> Option<Reply> { reply(c.reason()?, None) }
}
impl CardKind for Question {
    fn header(&self, _: &Decision) -> (Icon, &'static str) { (Icon::CircleDot, "asks") }
    fn notice(&self) -> &'static str { "has a question" }
    fn settings_label(&self) -> &'static str { "Questions" }
    fn options(&self, c: &Card) -> usize { c.decision.options.len() }
    fn choose(&self, c: &mut Card, i: usize) -> Option<Reply> {
        if !c.decision.multi {
            return reply(c.decision.options[i].clone(), None);
        }
        c.picked[i] = !c.picked[i];
        c.selected = Some(i);
        None
    }
    fn confirm(&self, c: &mut Card) -> Option<Reply> {
        let d = &c.decision;
        match c.selected {
            _ if d.multi && c.picked.contains(&true) => Some(Reply { values: d.options.iter().zip(&c.picked).filter(|(_, p)| **p).map(|(o, _)| o.clone()).collect(), reason: None }),
            Some(i) if !d.multi => reply(d.options[i].clone(), None),
            _ => Self::typed(c),
        }
    }
    fn dismiss(&self, _: &mut Card) -> Option<Reply> { Some(Reply { values: Vec::new(), reason: None }) }
    fn submit_text(&self, c: &mut Card) -> Option<Reply> { Self::typed(c) }
    fn body<'a>(&self, c: &'a Card, active: bool, _: &CardCtx) -> Element<'a, Message> {
        let d = &c.decision;
        let mut body = column![text(&d.body).size(ts(T::Body))].spacing(sp(Sp::M));
        if d.is_waiting() {
            let options = d.options.iter().enumerate().map(|(i, o)| match d.multi {
                true => checkbox(c.picked[i]).label(format!("{} {o}", i + 1)).text_size(ts(T::Label)).style(kit::check).on_toggle_maybe(active.then_some(move |_| Message::Choose(d.id, i))).into(),
                false => option(c, i, o, active, false),
            });
            let answer = row![text_field(c, "Type your own answer", active), action("Send", on(c, active, Message::SubmitText), true)];
            let answer = answer.push(d.multi.then(|| action("Submit", on(c, active, Message::Submit), true))).push(action("Skip", on(c, active, Message::Skip), false));
            body = body.push(column(options).spacing(sp(Sp::S))).push(answer.align_y(Vertical::Center).spacing(sp(Sp::S)));
        }
        body.into()
    }
    fn default_values(&self, d: &Decision) -> Option<Vec<String>> {
        let valid = match d.default.as_slice() {
            [] => false,
            [_] => true,
            many => d.multi && many.iter().all(|a| d.options.contains(a)),
        };
        valid.then(|| d.default.clone())
    }
    /// An option label picks that option; anything else is the typed answer.
    fn policy(&self, d: &Decision, configured: &str) -> Option<(String, bool)> {
        Some((d.options.iter().find(|o| o.eq_ignore_ascii_case(configured)).map_or(configured, String::as_str).to_owned(), false))
    }
    fn presets(&self) -> Vec<(&'static str, &'static str)> { Vec::new() }
}

struct Plan;
impl Plan {
    fn reply(c: &mut Card, choice: Choice) -> Option<Reply> {
        match choice.answer {
            answer::EDIT => {
                (c.editor, c.selected) = (Some(text_editor::Content::with_text(&c.decision.body)), None);
                None
            }
            answer::REJECT => reply(choice.answer, c.reason()),
            _ => reply(choice.answer, None),
        }
    }
}
impl CardKind for Plan {
    fn header(&self, _: &Decision) -> (Icon, &'static str) { (Icon::FileText, "proposes a plan") }
    fn notice(&self) -> &'static str { "has a plan to review" }
    fn settings_label(&self) -> &'static str { "Plan reviews" }
    fn options(&self, c: &Card) -> usize { if c.editor.is_none() { PLANS.len() } else { 0 } }
    fn choose(&self, c: &mut Card, i: usize) -> Option<Reply> { Self::reply(c, PLANS[i]) }
    fn confirm(&self, c: &mut Card) -> Option<Reply> {
        match &c.editor {
            Some(editor) => reply(answer::EDIT, Some(editor.text())),
            None => Self::reply(c, PLANS[c.selected?]),
        }
    }
    fn dismiss(&self, c: &mut Card) -> Option<Reply> { if c.editor.take().is_some() { None } else { Self::reply(c, PLANS[2]) } }
    fn submit_text(&self, c: &mut Card) -> Option<Reply> { Self::reply(c, PLANS[2]) }
    fn body<'a>(&self, c: &'a Card, active: bool, cx: &CardCtx) -> Element<'a, Message> {
        let id = c.decision.id;
        if let Some(editor) = &c.editor {
            // Without `on_action` the editor is read only.
            let editor = text_editor(editor).height(320).size(ts(T::Label)).font(Font::MONOSPACE).style(kit::editor);
            let editor = if active { editor.on_action(move |a| Message::EditPlan(id, a)) } else { editor };
            let buttons = row![action("Submit edited plan", on(c, active, Message::Submit), true), action("Cancel", on(c, active, Message::CancelEdit), false)];
            return column![editor, buttons.spacing(sp(Sp::S))].spacing(sp(Sp::M)).into();
        }
        let waiting = c.decision.is_waiting().then(|| column![choices(c, &PLANS, active, |k| k.answer == answer::APPROVE), text_field(c, "Feedback for rejecting", active)].spacing(sp(Sp::M)));
        column![markdown::view(&c.plan, cx.markdown).map(Message::Link)].push(waiting).spacing(sp(Sp::M)).into()
    }
    fn default_values(&self, d: &Decision) -> Option<Vec<String>> {
        matches!(d.default.as_slice(), [a] if find(&PLANS, a).is_some_and(|c| c.answer != answer::EDIT)).then(|| d.default.clone())
    }
    fn outcome(&self, first: &str) -> Tone {
        match find(&PLANS, first) {
            Some(c) if c.answer == answer::REJECT => Tone::Danger,
            Some(_) => Tone::Ok,
            None => Tone::Normal,
        }
    }
    fn policy(&self, _: &Decision, configured: &str) -> Option<(String, bool)> {
        find(&PLANS, configured).filter(|c| c.answer != answer::EDIT).map(|c| (configured.to_owned(), c.answer == answer::REJECT))
    }
    fn presets(&self) -> Vec<(&'static str, &'static str)> { [PLANS[2], PLANS[0]].map(|c| (c.answer, c.label)).to_vec() }
}

/// Form answer that submits the defaults the form declares.
const FORM_DEFAULTS: &str = "{}";

struct FormCard;
impl CardKind for FormCard {
    fn header(&self, _: &Decision) -> (Icon, &'static str) { (Icon::SlidersHorizontal, "needs input") }
    fn notice(&self) -> &'static str { "needs a form filled in" }
    fn settings_label(&self) -> &'static str { "Forms" }
    fn options(&self, _: &Card) -> usize { 0 }
    fn choose(&self, _: &mut Card, _: usize) -> Option<Reply> { None }
    fn confirm(&self, c: &mut Card) -> Option<Reply> {
        match &mut c.form {
            Some(Ok(form)) => reply(form.submit()?, None),
            _ => None,
        }
    }
    fn dismiss(&self, _: &mut Card) -> Option<Reply> { Some(Reply { values: Vec::new(), reason: None }) }
    fn submit_text(&self, _: &mut Card) -> Option<Reply> { None }
    fn body<'a>(&self, c: &'a Card, active: bool, _: &CardCtx) -> Element<'a, Message> {
        let d = &c.decision;
        let mut body = column![].push((!d.body.is_empty()).then(|| text(&d.body).size(ts(T::Body)))).spacing(sp(Sp::M));
        let skip = action("Skip", on(c, active, Message::Skip), false);
        let problem = match &c.form {
            _ if !d.is_waiting() => return body.into(),
            Some(Ok(form)) => return body.push(form_view(d.id, form, active)).push(row![action("Submit", on(c, active, Message::Submit), true), skip].spacing(sp(Sp::S))).into(),
            Some(Err(error)) => format!("This form can't be shown: {error}"),
            None => "This form declares no fields".to_owned(),
        };
        body = body.push(text(problem).size(ts(T::Label)).style(kit::text(Tone::Danger)));
        body.push(skip).into()
    }
    fn default_values(&self, d: &Decision) -> Option<Vec<String>> {
        matches!(d.default.as_slice(), [json] if serde_json::from_str::<serde_json::Value>(json).is_ok_and(|v| v.is_object())).then(|| d.default.clone())
    }
    /// The form's declared defaults with the configured object's values over them.
    fn policy(&self, d: &Decision, configured: &str) -> Option<(String, bool)> {
        let Ok(serde_json::Value::Object(overrides)) = serde_json::from_str(configured) else { return None };
        let defaults = d.fields.as_deref().and_then(|s| Form::parse(s).ok()?.submit()).and_then(|json| serde_json::from_str(&json).ok());
        let mut values: serde_json::Map<String, serde_json::Value> = defaults.unwrap_or_default();
        values.extend(overrides);
        Some((serde_json::Value::Object(values).to_string(), false))
    }
    fn presets(&self) -> Vec<(&'static str, &'static str)> { vec![(FORM_DEFAULTS, "Submit the form's defaults")] }
}

fn form_view<'a>(id: NodeId, form: &'a Form, active: bool) -> Element<'a, Message> {
    let fields = form.fields.iter().zip(&form.values).zip(&form.errors).enumerate().map(|(i, ((field, value), error))| {
        let set = move |input| Message::Field(id, i, input);
        let label = if field.required { format!("{} *", field.label) } else { field.label.clone() };
        let labels = match &field.ty {
            FieldType::Enum { labels, .. } | FieldType::Multi { labels, .. } => labels.as_slice(),
            _ => &[],
        };
        let input: Element<'a, Message> = match value {
            FieldValue::Bool(on) => checkbox(*on).label(field.label.as_str()).text_size(ts(T::Label)).style(kit::check).on_toggle_maybe(active.then_some(move |b| set(FieldInput::Bool(b)))).into(),
            FieldValue::Choice(choice) if active => {
                let pick = move |label: String| set(FieldInput::Choice(labels.iter().position(|l| *l == label).unwrap_or_default()));
                pick_list(labels, choice.and_then(|c| labels.get(c)), pick).placeholder("Choose…").text_size(ts(T::Label)).style(kit::pick).into()
            }
            FieldValue::Choice(choice) => text(choice.and_then(|c| labels.get(c)).map_or("", String::as_str)).into(),
            FieldValue::Picks(picks) => column(labels.iter().zip(picks).enumerate().map(|(n, (label, on))| {
                checkbox(*on).label(label.as_str()).text_size(ts(T::Label)).style(kit::check).on_toggle_maybe(active.then_some(move |_| set(FieldInput::Toggle(n)))).into()
            })).spacing(sp(Sp::S)).into(),
            FieldValue::Text(raw) => {
                let input = text_input(&field.name, raw).size(ts(T::Label)).padding([sp(Sp::S), sp(Sp::M)]).style(kit::input);
                input.on_input_maybe(active.then_some(move |t| set(FieldInput::Text(t)))).on_submit_maybe(active.then_some(Message::Submit(id))).into()
            }
        };
        let caption = |s: String, tone| text(s).size(ts(T::Caption)).style(kit::text(tone));
        column![text(label).size(ts(T::Label))].push(field.description.clone().map(|d| caption(d, Tone::Muted))).push(input).push(error.map(|e| caption(e.to_string(), Tone::Danger))).spacing(sp(Sp::Xs)).into()
    });
    column(fields).spacing(sp(Sp::M)).into()
}

/// `body` parsed as a unified diff; `None` when it is no parseable diff with lines.
fn parse_diff(body: &str) -> Option<Vec<FileDiff>> { parse_unified(body).ok().filter(|f| !f.is_empty() && f.iter().any(|f| !f.lines().is_empty())) }

/// Each file's path, then its lines on a well with added and removed lines tinted.
fn diff_view(files: &[FileDiff], full: bool) -> Element<'_, Message> {
    let limit = if full { usize::MAX } else { PREVIEW_LINES };
    let lines = files.iter().flat_map(|file| {
        let head = text(file.path()).font(Font::MONOSPACE).size(ts(T::Label)).style(kit::text(Tone::Muted)).into();
        std::iter::once(head).chain(file.lines().iter().enumerate().map(|(i, line)| {
            let (mark, tone, tint) = match line.tag {
                Tag::Insert => ('+', Tone::Ok, Some(C::AddedBg)),
                Tag::Delete => ('-', Tone::Danger, Some(C::RemovedBg)),
                Tag::Equal => (' ', Tone::Normal, None),
            };
            let line = text(format!("{mark}{}", file.line_text(i))).font(Font::MONOSPACE).size(ts(T::Label)).style(kit::text(tone));
            match tint {
                Some(role) => container(line).width(Fill).style(kit::fill(role, 0.0)).into(),
                None => line.into(),
            }
        }))
    });
    container(column(lines.take(limit).collect::<Vec<_>>())).padding([sp(Sp::Xs), sp(Sp::S)]).width(Fill).style(kit::container(Surface::Well)).into()
}
