//! One decision card: the `<decision>` it shows, its input state, per-kind behaviour and view.

use iced::alignment::Vertical;
use iced::widget::{button, checkbox, column, container, markdown, pick_list, row, text, text_editor, text_input};
use iced::{Element, Fill, Font};
use loa_contracts::harness::Answer;
use loa_core::{DecisionKind as K, DecisionStatus, Dom, ElementKind, Node, NodeId, answer, attr};

use super::form::{FieldType, FieldValue, Form};
use super::{CardMsg, FieldInput, TIMEOUT_BY};
use crate::kit::icons::{Icon, icon};
use crate::kit::style::{self as kit, ButtonKind, Surface, Tone};
use crate::kit::theme::{ColorRole as C, SpaceRole as Sp, TextRole as T, sp, text_size as ts};

/// One `<decision>` node as plain data.
#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    pub id: NodeId, pub kind: K, pub status: DecisionStatus, pub title: Option<String>, pub body: String, pub options: Vec<String>, pub multi: bool,
    pub answer: Vec<String>, pub by: Option<String>, pub reason: Option<String>, pub fields: Option<String>, pub default: Vec<String>,
    pub timeout_ms: Option<i64>, pub created: Option<i64>, pub tool: Option<String>, pub harness: Option<String>,
}

impl Decision {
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
            kind: node.str_attr(attr::KIND).and_then(K::parse)?,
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

    /// Approval buttons in shortcut order: "Allow for this session" only when offered.
    fn approvals(&self) -> Vec<Choice> { APPROVALS.into_iter().filter(|c| c.0 != answer::ALLOW_SESSION || self.options.iter().any(|o| o == answer::ALLOW_SESSION)).collect() }

    /// `value` as an approval this decision offers: "allow for this session" falls back to "allow once".
    fn approval(&self, value: &str) -> Option<Choice> {
        let c = find(&APPROVALS, value)?;
        Some(if c.0 == answer::ALLOW_SESSION && self.approvals().len() < 3 { APPROVALS[0] } else { c })
    }

    /// The decision's own default values when they are a valid answer.
    fn default_values(&self) -> Option<Vec<String>> {
        let d = &self.default;
        let valid = match self.kind {
            K::Approval => return Some(vec![self.approval(d.first().filter(|_| d.len() == 1)?)?.0.to_owned()]),
            K::Question => d.len() == 1 || (d.len() > 1 && self.multi && d.iter().all(|a| self.options.contains(a))),
            K::Plan => matches!(d.as_slice(), [a] if find(&PLANS, a).is_some_and(|c| c.0 != answer::EDIT)),
            K::Form => matches!(d.as_slice(), [json] if serde_json::from_str::<serde_json::Value>(json).is_ok_and(|v| v.is_object())),
        };
        valid.then(|| d.clone())
    }

    /// The answer the unattended policy's `configured` value gives, and whether it refuses.
    pub fn policy(&self, configured: &str) -> Option<(String, bool)> {
        match self.kind {
            K::Approval => self.approval(configured).map(|c| (c.0.to_owned(), c.0 == answer::DENY)),
            K::Question => Some((self.options.iter().find(|o| o.eq_ignore_ascii_case(configured)).map_or(configured, String::as_str).to_owned(), false)),
            K::Plan => find(&PLANS, configured).filter(|c| c.0 != answer::EDIT).map(|c| (c.0.to_owned(), c.0 == answer::REJECT)),
            K::Form => {
                let Ok(serde_json::Value::Object(overrides)) = serde_json::from_str(configured) else { return None };
                let defaults = self.fields.as_deref().and_then(|s| Form::parse(s).ok()?.submit()).and_then(|json| serde_json::from_str(&json).ok());
                let mut values: serde_json::Map<String, serde_json::Value> = defaults.unwrap_or_default();
                values.extend(overrides);
                Some((serde_json::Value::Object(values).to_string(), false))
            }
        }
    }

    /// One line about what it asks: tool or title, then the first line of its body.
    pub fn summary(&self) -> String {
        let first = self.body.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
        let lead = if self.kind == K::Approval && self.tool.is_some() { self.tool.as_ref() } else { self.title.as_ref() };
        match lead {
            Some(lead) if first.is_empty() => lead.clone(),
            Some(lead) => format!("{lead}: {first}"),
            None => first.to_owned(),
        }
    }
}

/// Wire answer, button label, how an answered card reads.
type Choice = (&'static str, &'static str, &'static str);
const APPROVALS: [Choice; 3] = [(answer::ALLOW_ONCE, "Allow once", "Allowed"), (answer::ALLOW_SESSION, "Allow for this session", "Allowed for this session"), (answer::DENY, "Deny", "Denied")];
const PLANS: [Choice; 3] = [(answer::APPROVE, "Approve", "Approved"), (answer::EDIT, "Edit", "Approved with edits"), (answer::REJECT, "Reject", "Rejected")];
fn find(choices: &[Choice], value: &str) -> Option<Choice> { choices.iter().copied().find(|c| c.0 == value) }

/// Answers the unattended settings offer per kind, as `(answer, label)`; empty takes typed text.
pub fn presets(kind: K) -> Vec<(&'static str, &'static str)> {
    match kind {
        K::Approval => APPROVALS.iter().rev().map(|c| (c.0, c.1)).collect(),
        K::Question => Vec::new(),
        K::Plan => vec![(PLANS[2].0, PLANS[2].1), (PLANS[0].0, PLANS[0].1)],
        K::Form => vec![("{}", "Submit the form's defaults")],
    }
}

pub fn settings_label(kind: K) -> &'static str { ["Approvals", "Questions", "Plan reviews", "Forms"][kind_index(kind)] }
pub fn notice(kind: K) -> &'static str { ["needs approval", "has a question", "has a plan to review", "needs a form filled in"][kind_index(kind)] }
fn kind_index(kind: K) -> usize { [K::Approval, K::Question, K::Plan, K::Form].iter().position(|k| *k == kind).unwrap_or(0) }

/// Values and reason of an answer, before the answering user is added.
pub type Reply = (Vec<String>, Option<String>);
fn reply(value: impl Into<String>, reason: Option<String>) -> Option<Reply> { Some((vec![value.into()], reason)) }

/// `pending`: answered locally, waiting for the DOM to record it. `text`: deny reason, reject feedback or the typed answer.
/// `diff`: line count of an approval body that is a unified diff. `since`: unix ms the wait started.
/// `own`: the decision's own default and deadline, which wins over the policy.
pub struct Card {
    pub decision: Decision, pub pending: bool, pub selected: Option<usize>, pub picked: Vec<bool>, pub text: String, plan: Vec<markdown::Item>,
    pub editor: Option<text_editor::Content>, form: Option<Result<Form, String>>, diff: Option<usize>, pub show_full: bool, pub since: i64,
    pub own: Option<(i64, Answer)>, pub fired: bool,
}

/// Lines of a diff shown before the rest waits behind a button.
const PREVIEW_LINES: usize = 300;

/// How a card is drawn: focused, view only, the local key and name, plan markdown settings.
pub struct Cx<'a> { pub focused: bool, pub view_only: bool, pub names: (&'a str, &'a str), pub markdown: markdown::Settings }

impl Card {
    pub fn new(decision: Decision, now: i64) -> Self {
        let since = decision.created.unwrap_or(now);
        let own = decision.timeout_ms.zip(decision.default_values()).map(|(t, values)| (since.saturating_add(t), Answer { values, reason: None, by: TIMEOUT_BY.to_owned() }));
        let mut card = Self { decision, pending: false, selected: None, picked: Vec::new(), text: String::new(), plan: Vec::new(), editor: None, form: None, diff: None, show_full: false, since, own, fired: false };
        card.parse(true, true, true);
        card
    }

    fn parse(&mut self, body: bool, fields: bool, options: bool) {
        let d = &self.decision;
        if body {
            self.plan = if d.kind == K::Plan { markdown::parse(&d.body).collect() } else { Vec::new() };
            let diff = d.kind == K::Approval && d.body.lines().any(|l| l.starts_with("@@")) && d.body.lines().any(|l| l.starts_with("+++ "));
            self.diff = diff.then(|| d.body.lines().count());
        }
        if fields {
            self.form = d.fields.as_deref().filter(|_| d.kind == K::Form).map(Form::parse);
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
        if decision != self.decision {
            let old = std::mem::replace(&mut self.decision, decision);
            let d = &self.decision;
            self.parse(old.body != d.body, old.fields != d.fields, old.options != d.options);
        }
    }

    pub fn open(&self) -> bool { self.decision.is_waiting() && !self.pending }
    fn reason(&self) -> Option<String> { Some(self.text.trim()).filter(|t| !t.is_empty()).map(str::to_owned) }

    fn options(&self) -> usize {
        match self.decision.kind {
            K::Approval => self.decision.approvals().len(),
            K::Question => self.decision.options.len(),
            K::Plan if self.editor.is_none() => PLANS.len(),
            _ => 0,
        }
    }

    /// Number key: highlight option `index` (tick it on a multi choice question).
    pub fn pick(&mut self, index: usize) {
        if index < self.options() {
            if self.decision.multi && self.decision.kind == K::Question {
                self.picked[index] = !self.picked[index];
            }
            self.selected = Some(index);
        }
    }

    fn answer_choice(&mut self, c: Choice) -> Option<Reply> {
        match c.0 {
            answer::EDIT => {
                (self.editor, self.selected) = (Some(text_editor::Content::with_text(&self.decision.body)), None);
                None
            }
            answer::DENY | answer::REJECT => reply(c.0, self.reason()),
            _ => reply(c.0, None),
        }
    }

    /// A click on option `index`.
    pub fn choose(&mut self, i: usize) -> Option<Reply> {
        if i >= self.options() {
            return None;
        }
        match self.decision.kind {
            K::Approval => self.answer_choice(self.decision.approvals()[i]),
            K::Plan => self.answer_choice(PLANS[i]),
            K::Question if !self.decision.multi => reply(self.decision.options[i].clone(), None),
            _ => {
                self.picked[i] = !self.picked[i];
                self.selected = Some(i);
                None
            }
        }
    }

    /// Enter, or the submit button.
    pub fn confirm(&mut self) -> Option<Reply> {
        let d = &self.decision;
        match d.kind {
            K::Approval => self.answer_choice(*d.approvals().get(self.selected?)?),
            K::Question if d.multi && self.picked.contains(&true) => Some((d.options.iter().zip(&self.picked).filter(|(_, p)| **p).map(|(o, _)| o.clone()).collect(), None)),
            K::Question => match self.selected {
                Some(i) if !d.multi => reply(d.options[i].clone(), None),
                _ => reply(self.reason()?, None),
            },
            K::Plan => match &self.editor {
                Some(editor) => reply(answer::EDIT, Some(editor.text())),
                None => self.answer_choice(PLANS[self.selected?]),
            },
            K::Form => match &mut self.form {
                Some(Ok(form)) => reply(form.submit()?, None),
                _ => None,
            },
        }
    }

    /// Esc or Skip: deny, reject (or leave plan editing), skip.
    pub fn dismiss(&mut self) -> Option<Reply> {
        match self.decision.kind {
            K::Approval => self.answer_choice(APPROVALS[2]),
            K::Plan if self.editor.take().is_some() => None,
            K::Plan => self.answer_choice(PLANS[2]),
            _ => Some((Vec::new(), None)),
        }
    }

    /// Enter in the card's text field.
    pub fn submit_text(&mut self) -> Option<Reply> {
        match self.decision.kind {
            K::Approval => self.answer_choice(APPROVALS[2]),
            K::Plan => self.answer_choice(PLANS[2]),
            K::Question => reply(self.reason()?, None),
            K::Form => None,
        }
    }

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

    pub fn view<'a>(&'a self, cx: &Cx) -> Element<'a, CardMsg> {
        let d = &self.decision;
        let (glyph, what) = match d.kind {
            K::Approval => (Icon::TriangleAlert, if d.tool.is_some() { "wants to run" } else { "needs approval" }),
            K::Question => (Icon::CircleDot, "asks"),
            K::Plan => (Icon::FileText, "proposes a plan"),
            K::Form => (Icon::SlidersHorizontal, "needs input"),
        };
        let accent = |s: String| text(s).size(ts(T::Body)).style(kit::text(Tone::Accent));
        let mut head = row![icon(glyph, ts(T::Body)), accent(format!("{} {what}", d.harness.as_deref().unwrap_or("The agent")))].push(d.tool.clone().map(accent));
        if !(d.kind == K::Approval && d.tool.is_some()) {
            head = head.push(d.title.as_deref().map(|t| text(t).size(ts(T::Label)).style(kit::text(Tone::Muted))));
        }
        let active = self.open() && !cx.view_only;
        let body = column![head.spacing(sp(Sp::S)).align_y(Vertical::Center), self.body(active, cx)].push(self.footer(cx)).spacing(sp(Sp::M));
        container(body).padding(sp(Sp::M)).width(Fill).style(kit::container(if cx.focused { Surface::Attention } else { Surface::Card })).into()
    }

    fn body<'a>(&'a self, active: bool, cx: &Cx) -> Element<'a, CardMsg> {
        let d = &self.decision;
        let id = d.id;
        let on = |m: fn(NodeId) -> CardMsg| active.then(|| m(id));
        let field = |placeholder: &'a str| -> Element<'a, CardMsg> {
            let input = text_input(placeholder, &self.text).size(ts(T::Label)).padding([sp(Sp::S), sp(Sp::M)]).style(kit::input);
            input.on_input_maybe(active.then_some(move |t| CardMsg::Text(id, t))).on_submit_maybe(on(CardMsg::SubmitText)).into()
        };
        let choices = |list: &[Choice], primary: &'static str| -> Element<'a, CardMsg> { row(list.iter().enumerate().map(|(i, c)| self.option(i, c.1, active, c.0 == primary))).spacing(sp(Sp::S)).into() };
        let waiting = d.is_waiting();
        match d.kind {
            K::Approval => {
                let preview: Element<'a, CardMsg> = match self.diff {
                    Some(lines) => {
                        let toggle = (lines > PREVIEW_LINES).then(|| {
                            let label = if self.show_full { "Show fewer lines".to_owned() } else { format!("Show all {lines} lines") };
                            button(text(label).size(ts(T::Label))).style(kit::button(ButtonKind::Ghost)).on_press(CardMsg::ToggleDiff(id))
                        });
                        column![diff_view(&d.body, self.show_full)].push(toggle).spacing(sp(Sp::S)).into()
                    }
                    None => container(text(&d.body).size(ts(T::Label)).font(Font::MONOSPACE)).padding([sp(Sp::Xs), sp(Sp::S)]).width(Fill).style(kit::container(Surface::Raised)).into(),
                };
                let buttons = waiting.then(|| {
                    let list = d.approvals();
                    let row = row(list.iter().enumerate().map(|(i, c)| self.option(i, c.1, active, c.0 != answer::DENY))).spacing(sp(Sp::S));
                    column![row, field("Reason for denying (optional)")].spacing(sp(Sp::M))
                });
                column![preview].push(buttons).spacing(sp(Sp::M)).into()
            }
            K::Question => {
                let mut body = column![text(&d.body).size(ts(T::Body))].spacing(sp(Sp::M));
                if waiting {
                    let options = d.options.iter().enumerate().map(|(i, o)| match d.multi {
                        true => checkbox(self.picked[i]).label(format!("{} {o}", i + 1)).text_size(ts(T::Label)).style(kit::check).on_toggle_maybe(active.then_some(move |_| CardMsg::Choose(id, i))).into(),
                        false => self.option(i, o, active, false),
                    });
                    let answer = row![field("Type your own answer"), action("Send", on(CardMsg::SubmitText), true)];
                    let answer = answer.push(d.multi.then(|| action("Submit", on(CardMsg::Submit), true))).push(action("Skip", on(CardMsg::Skip), false));
                    body = body.push(column(options).spacing(sp(Sp::S))).push(answer.align_y(Vertical::Center).spacing(sp(Sp::S)));
                }
                body.into()
            }
            K::Plan => {
                if let Some(editor) = &self.editor {
                    let editor = text_editor(editor).height(320).size(ts(T::Label)).font(Font::MONOSPACE).style(kit::editor);
                    let editor = if active { editor.on_action(move |a| CardMsg::EditPlan(id, a)) } else { editor };
                    let buttons = row![action("Submit edited plan", on(CardMsg::Submit), true), action("Cancel", on(CardMsg::CancelEdit), false)];
                    return column![editor, buttons.spacing(sp(Sp::S))].spacing(sp(Sp::M)).into();
                }
                let buttons = waiting.then(|| column![choices(&PLANS, answer::APPROVE), field("Feedback for rejecting")].spacing(sp(Sp::M)));
                column![markdown::view(&self.plan, cx.markdown).map(CardMsg::Link)].push(buttons).spacing(sp(Sp::M)).into()
            }
            K::Form => {
                let body = column![].push((!d.body.is_empty()).then(|| text(&d.body).size(ts(T::Body)))).spacing(sp(Sp::M));
                let skip = action("Skip", on(CardMsg::Skip), false);
                let problem = match &self.form {
                    _ if !waiting => return body.into(),
                    Some(Ok(form)) => return body.push(form_view(id, form, active)).push(row![action("Submit", on(CardMsg::Submit), true), skip].spacing(sp(Sp::S))).into(),
                    Some(Err(error)) => format!("This form can't be shown: {error}"),
                    None => "This form declares no fields".to_owned(),
                };
                body.push(text(problem).size(ts(T::Label)).style(kit::text(Tone::Danger))).push(skip).into()
            }
        }
    }

    /// A numbered option button; the one a number key highlighted is marked.
    fn option<'a>(&self, i: usize, label: &'a str, active: bool, primary: bool) -> Element<'a, CardMsg> {
        let content = row![text(i + 1).font(Font::MONOSPACE).size(ts(T::Caption)), text(label).size(ts(T::Label))].spacing(sp(Sp::S)).align_y(Vertical::Center);
        let kind = if primary { ButtonKind::Accent } else if self.selected == Some(i) { ButtonKind::Tab { active: true } } else { ButtonKind::Secondary };
        button(content).padding([sp(Sp::Xs), sp(Sp::M)]).style(kit::button(kind)).on_press_maybe(active.then_some(CardMsg::Choose(self.decision.id, i))).into()
    }

    /// Status line: who answered, why it closed, or why it can't be clicked.
    fn footer<'a>(&'a self, cx: &Cx) -> Option<Element<'a, CardMsg>> {
        let d = &self.decision;
        let by = |prefix: &str| match d.by.as_deref() {
            Some(TIMEOUT_BY) => format!("{prefix} by timeout (default answer)"),
            Some(by) => format!("{prefix} by {}", node_name(by, cx.names)),
            None => prefix.to_owned(),
        };
        let list = if d.kind == K::Approval { &APPROVALS[..] } else if d.kind == K::Plan { &PLANS[..] } else { &[] };
        let summary = match d.answer.as_slice() {
            [] => "Skipped".to_owned(),
            [a] if let Some(c) = find(list, a) => c.2.to_owned(),
            values => values.join(", "),
        };
        let tone = match d.answer.first().and_then(|a| find(list, a)) {
            Some(c) if c.0 == answer::DENY || c.0 == answer::REJECT => Tone::Danger,
            Some(_) => Tone::Ok,
            None if d.answer.is_empty() => Tone::Muted,
            None => Tone::Normal,
        };
        let (status, tone) = match d.status {
            DecisionStatus::Waiting if self.pending => ("Sending answer…".to_owned(), Tone::Muted),
            DecisionStatus::Waiting if cx.view_only => ("View only: you can't answer this prompt".to_owned(), Tone::Muted),
            DecisionStatus::Waiting => return None,
            DecisionStatus::Answered => (by(&summary), tone),
            DecisionStatus::Expired => (by("Expired"), Tone::Muted),
            DecisionStatus::Cancelled => ("Cancelled".to_owned(), Tone::Muted),
        };
        let mut footer = column![text(status).size(ts(T::Body)).style(kit::text(tone))].spacing(sp(Sp::S));
        if d.status == DecisionStatus::Answered {
            if let (K::Form, [json]) = (d.kind, d.answer.as_slice()) {
                footer = footer.push(text(json).size(ts(T::Label)).font(Font::MONOSPACE));
            }
            let edited = d.kind == K::Plan && d.answer.first().map(String::as_str) == Some(answer::EDIT);
            footer = footer.push(d.reason.as_deref().map(|r| text(r).size(ts(T::Label)).style(kit::text(Tone::Muted)).font(if edited { Font::MONOSPACE } else { Font::DEFAULT })));
        }
        Some(footer.into())
    }
}

/// How `by` reads: the local key as the local name, long alphanumeric node keys as their first 8 characters.
fn node_name<'a>(by: &'a str, (local, name): (&str, &'a str)) -> &'a str {
    if by == local && !name.is_empty() { name } else if by.len() >= 32 && by.bytes().all(|b| b.is_ascii_alphanumeric()) { &by[..8] } else { by }
}

fn action<'a>(label: &'a str, on: Option<CardMsg>, primary: bool) -> button::Button<'a, CardMsg> {
    let kind = if primary { ButtonKind::Accent } else { ButtonKind::Secondary };
    button(text(label).size(ts(T::Label))).padding([sp(Sp::Xs), sp(Sp::M)]).style(kit::button(kind)).on_press_maybe(on)
}

fn form_view(id: NodeId, form: &Form, active: bool) -> Element<'_, CardMsg> {
    let fields = form.fields.iter().zip(&form.values).zip(&form.errors).enumerate().map(|(i, ((field, value), error))| {
        let set = move |input| CardMsg::Field(id, i, input);
        let label = if field.required { format!("{} *", field.label) } else { field.label.clone() };
        let labels = match &field.ty {
            FieldType::Enum { labels, .. } | FieldType::Multi { labels, .. } => labels.as_slice(),
            _ => &[],
        };
        let input: Element<'_, CardMsg> = match value {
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
                input.on_input_maybe(active.then_some(move |t| set(FieldInput::Text(t)))).on_submit_maybe(active.then_some(CardMsg::Submit(id))).into()
            }
        };
        let caption = |s: String, tone| text(s).size(ts(T::Caption)).style(kit::text(tone));
        column![text(label).size(ts(T::Label))].push(field.description.clone().map(|d| caption(d, Tone::Muted))).push(input).push(error.map(|e| caption(e.to_string(), Tone::Danger))).spacing(sp(Sp::Xs)).into()
    });
    column(fields).spacing(sp(Sp::M)).into()
}

/// A unified diff: file paths muted, added and removed lines tinted, on a well.
fn diff_view(body: &str, full: bool) -> Element<'_, CardMsg> {
    let lines = body.lines().filter(|l| !(l.starts_with("diff ") || l.starts_with("index ") || l.starts_with("--- "))).take(if full { usize::MAX } else { PREVIEW_LINES });
    let lines = lines.map(|line| -> Element<'_, CardMsg> {
        let mono = |s: &'_ str, tone| text(s.to_owned()).font(Font::MONOSPACE).size(ts(T::Label)).style(kit::text(tone));
        if let Some(path) = line.strip_prefix("+++ ") {
            return mono(path.strip_prefix("b/").unwrap_or(path), Tone::Muted).into();
        }
        let (tone, tint) = match line.as_bytes().first() {
            Some(b'+') => (Tone::Ok, Some(C::AddedBg)),
            Some(b'-') => (Tone::Danger, Some(C::RemovedBg)),
            Some(b'@') => (Tone::Muted, None),
            _ => (Tone::Normal, None),
        };
        match tint {
            Some(role) => container(mono(line, tone)).width(Fill).style(kit::fill(role, 0.0)).into(),
            None => mono(line, tone).into(),
        }
    });
    container(column(lines)).padding([sp(Sp::Xs), sp(Sp::S)]).width(Fill).style(kit::container(Surface::Well)).into()
}
