mod approval;

use iced::alignment::Vertical;
use iced::widget::{Id, button, column, container, markdown, row, text_editor};
use iced::{Element, Fill};
use omgui_core::{DecisionKind as K, DecisionStatus, NodeId, answer};

use omgui_session::decision::form::{FieldType, FieldValue, Form};
use omgui_session::decision::{APPROVALS, Choice, Decision, PLANS, TIMEOUT_BY, find};
use super::{CardMsg, FieldInput};
use omgui_ui_kit::icons::{Icon, colored, icon};
use omgui_ui_kit::style::{self as kit, ButtonKind, Surface, Tone};
use omgui_ui_kit::theme::{ColorRole as C, SpaceRole as Sp, TextRole as T, sp, text_size as ts, tokens};
use omgui_ui_kit::widgets::{checkbox, code, editor_field, input, label, markdown_view, plain, select};


pub fn settings_label(kind: K) -> &'static str { ["Approvals", "Questions", "Plan reviews", "Forms"][kind_index(kind)] }
pub fn notice(kind: K) -> &'static str { ["needs approval", "has a question", "has a plan to review", "needs a form filled in"][kind_index(kind)] }
fn kind_index(kind: K) -> usize { [K::Approval, K::Question, K::Plan, K::Form].iter().position(|k| *k == kind).unwrap_or(0) }

pub type Reply = (Vec<String>, Option<String>);
fn reply(value: impl Into<String>, reason: Option<String>) -> Option<Reply> { Some((vec![value.into()], reason)) }

pub struct Card {
    pub decision: Decision, pub pending: bool, pub selected: Option<usize>, pub picked: Vec<bool>, pub text: String, plan: Vec<markdown::Item>,
    pub editor: Option<text_editor::Content>, form: Option<Result<Form, String>>, diff: Option<usize>, pub show_full: bool,
    approval_focus: Id,
}

const PREVIEW_LINES: usize = 300;

pub struct Cx { pub focused: bool, pub view_only: bool, pub by: Option<String>, pub markdown: markdown::Settings }

impl Card {
    pub fn new(decision: Decision) -> Self {
        let mut card = Self { decision, pending: false, selected: None, picked: Vec::new(), text: String::new(), plan: Vec::new(), editor: None, form: None, diff: None, show_full: false, approval_focus: Id::unique() };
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
            self.picked = d.options.iter().map(|o| d.multi && d.default.contains(o)).collect();
            self.selected = (!d.multi).then(|| d.default.first().and_then(|v| d.options.iter().position(|o| o == v))).flatten();
        }
        if !d.is_waiting() {
            (self.pending, self.editor) = (false, None);
        }
    }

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
            K::Question => self.decision.options.len(),
            K::Plan if self.editor.is_none() => PLANS.len(),
            _ => 0,
        }
    }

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

    pub fn choose(&mut self, i: usize) -> Option<Reply> {
        match self.decision.kind {
            K::Approval => {
                // Resolve the advertised key, not a position in the filtered row.
                // A changed set of options must not reinterpret a queued click or key.
                let value = APPROVALS.get(i)?.0;
                self.answer_choice(self.decision.approval(value).filter(|c| c.0 == value)?)
            }
            _ if i >= self.options() => None,
            K::Plan => self.answer_choice(PLANS[i]),
            K::Question if !self.decision.multi => reply(self.decision.options[i].clone(), None),
            _ => {
                self.picked[i] = !self.picked[i];
                self.selected = Some(i);
                None
            }
        }
    }

    pub fn confirm(&mut self) -> Option<Reply> {
        let d = &self.decision;
        match d.kind {
            K::Approval => None,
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

    pub fn dismiss(&mut self) -> Option<Reply> {
        match self.decision.kind {
            K::Approval => self.answer_choice(APPROVALS[2]),
            K::Plan if self.editor.take().is_some() => None,
            K::Plan => self.answer_choice(PLANS[2]),
            _ => Some((Vec::new(), None)),
        }
    }

    pub fn submit_text(&mut self) -> Option<Reply> {
        match self.decision.kind {
            K::Approval => None,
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
        let warning = d.kind == K::Approval && d.is_waiting();
        let glyph = if warning { colored(glyph, ts(T::Body), tokens().color(C::OnWarnFill)) } else { icon(glyph, ts(T::Body)).style(kit::tint(Tone::Muted)) };
        let mut head = row![glyph, plain(format!("{} {what}", d.harness.as_deref().unwrap_or("The agent")), T::Label)];
        head = head.push(d.tool.as_deref().map(|tool| plain(tool, T::Label)));
        if !(d.kind == K::Approval && d.tool.is_some()) {
            head = head.push(d.title.as_deref().map(|t| plain(t, T::Label)));
        }
        let head = head.spacing(sp(Sp::S)).align_y(Vertical::Center);
        let head: Element<'a, CardMsg> = if warning {
            container(head).padding(kit::surface_padding(Surface::Warning, sp(Sp::S))).width(Fill).style(kit::container(Surface::Warning)).into()
        } else { head.into() };
        let active = self.open() && !cx.view_only;
        let body = column![head, self.body(active, cx)].push(self.footer(cx)).spacing(sp(Sp::M));
        let surface = if cx.focused { Surface::Attention } else { Surface::Card };
        container(body).padding(kit::surface_padding(surface, sp(Sp::M))).width(Fill).style(kit::container(surface)).into()
    }

    fn body<'a>(&'a self, active: bool, cx: &Cx) -> Element<'a, CardMsg> {
        let d = &self.decision;
        let id = d.id;
        let on = |m: fn(NodeId) -> CardMsg| active.then(|| m(id));
        let field = |placeholder: &'a str| -> Element<'a, CardMsg> {
            let input = input(placeholder, &self.text, T::Label, [sp(Sp::S), sp(Sp::M)]);
            input.on_input_maybe(active.then_some(move |t| CardMsg::Text(id, t))).on_submit_maybe(on(CardMsg::SubmitText)).into()
        };
        let choices = |list: &[Choice]| -> Element<'a, CardMsg> {
            row(list.iter().enumerate().map(|(i, c)| self.option(i, c.1, active, choice_kind(c.0)))).spacing(sp(Sp::S)).into()
        };
        let waiting = d.is_waiting();
        match d.kind {
            K::Approval => {
                let preview: Element<'a, CardMsg> = match self.diff {
                    Some(lines) => {
                        let toggle = (lines > PREVIEW_LINES).then(|| {
                            let label = if self.show_full { "Show fewer lines".to_owned() } else { format!("Show all {lines} lines") };
                            button(plain(label, T::Label)).style(kit::button(ButtonKind::Ghost)).on_press(CardMsg::ToggleDiff(id))
                        });
                        column![diff_view(&d.body, self.show_full)].push(toggle).spacing(sp(Sp::S)).into()
                    }
                    None => container(code(&d.body, T::Label)).padding([sp(Sp::Xs), sp(Sp::S)]).width(Fill).style(kit::container(Surface::Raised)).into(),
                };
                let buttons = waiting.then(|| {
                    let reason = input("Reason for denying (optional)", &self.text, T::Label, [sp(Sp::S), sp(Sp::M)])
                        .on_input_maybe(active.then_some(move |text| CardMsg::Text(id, text)));
                    let hint = active.then(|| label(approval::KEY_HINT, T::Caption, Tone::Muted));
                    column![reason].push(hint)
                        .push(approval::choices(d, active.then_some(&self.approval_focus)))
                        .spacing(sp(Sp::M))
                });
                column![preview].push(buttons).spacing(sp(Sp::M)).into()
            }
            K::Question => {
                let mut body = column![plain(&d.body, T::Body)].spacing(sp(Sp::M));
                if waiting {
                    let options = d.options.iter().enumerate().map(|(i, o)| match d.multi {
                        true => checkbox(self.picked[i], T::Label).label(format!("{} {o}", i + 1)).on_toggle_maybe(active.then_some(move |_| CardMsg::Choose(id, i))).into(),
                        false => self.option(i, o, active, ButtonKind::Secondary),
                    });
                    let answer = row![field("Type your own answer"), action("Send", on(CardMsg::SubmitText), true)];
                    let answer = answer.push(d.multi.then(|| action("Submit", on(CardMsg::Submit), true))).push(action("Skip", on(CardMsg::Skip), false));
                    body = body.push(column(options).spacing(sp(Sp::S))).push(answer.align_y(Vertical::Center).spacing(sp(Sp::S)));
                }
                body.into()
            }
            K::Plan => {
                if let Some(editor) = &self.editor {
                    let editor = editor_field(editor, T::Label, T::Mono, sp(Sp::S)).height(320);
                    let editor = if active { editor.on_action(move |a| CardMsg::EditPlan(id, a)) } else { editor };
                    let buttons = row![action("Submit edited plan", on(CardMsg::Submit), true), action("Cancel", on(CardMsg::CancelEdit), false)];
                    return column![editor, buttons.spacing(sp(Sp::S))].spacing(sp(Sp::M)).into();
                }
                let buttons = waiting.then(|| column![choices(&PLANS), field("Feedback for rejecting")].spacing(sp(Sp::M)));
                column![markdown_view(&self.plan, cx.markdown).map(CardMsg::Link)].push(buttons).spacing(sp(Sp::M)).into()
            }
            K::Form => {
                let body = column![].push((!d.body.is_empty()).then(|| plain(&d.body, T::Body))).spacing(sp(Sp::M));
                let skip = action("Skip", on(CardMsg::Skip), false);
                let problem = match &self.form {
                    _ if !waiting => return body.into(),
                    Some(Ok(form)) => return body.push(form_view(id, form, active)).push(row![action("Submit", on(CardMsg::Submit), true), skip].spacing(sp(Sp::S))).into(),
                    Some(Err(error)) => format!("This form can't be shown: {error}"),
                    None => "This form declares no fields".to_owned(),
                };
                body.push(label(problem, T::Label, Tone::Danger)).push(skip).into()
            }
        }
    }

    fn option<'a>(&self, i: usize, label: &'a str, active: bool, kind: ButtonKind) -> Element<'a, CardMsg> {
        let content = row![code(i + 1, T::Caption), plain(label, T::Label)].spacing(sp(Sp::S)).align_y(Vertical::Center);
        let kind = if self.selected == Some(i) { ButtonKind::Tab { active: true } } else { kind };
        button(content).padding(kit::button_padding(kind, [sp(Sp::Xs), sp(Sp::M)])).style(kit::button(kind)).on_press_maybe(active.then_some(CardMsg::Choose(self.decision.id, i))).into()
    }

    fn footer<'a>(&'a self, cx: &Cx) -> Option<Element<'a, CardMsg>> {
        let d = &self.decision;
        let by = |prefix: &str| match d.by.as_deref() {
            Some(TIMEOUT_BY) => format!("{prefix} by timeout (default answer)"),
            Some(by) => format!("{prefix} by {}", cx.by.as_deref().unwrap_or(by)),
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
        let mut footer = column![label(status, T::Body, tone)].spacing(sp(Sp::S));
        if d.status == DecisionStatus::Answered {
            if let (K::Form, [json]) = (d.kind, d.answer.as_slice()) {
                footer = footer.push(code(json, T::Label));
            }
            let edited = d.kind == K::Plan && d.answer.first().map(String::as_str) == Some(answer::EDIT);
            footer = footer.push(d.reason.as_deref().map(|r| label(r, T::Label, Tone::Muted).font(if edited { tokens().font(T::Mono) } else { tokens().font(T::Label) })));
        }
        Some(footer.into())
    }
}

fn choice_kind(choice: &str) -> ButtonKind {
    match choice {
        answer::ALLOW_ONCE | answer::APPROVE => ButtonKind::Primary,
        answer::DENY | answer::REJECT => ButtonKind::Danger,
        _ => ButtonKind::Secondary,
    }
}

fn action<'a>(label: &'a str, on: Option<CardMsg>, primary: bool) -> button::Button<'a, CardMsg> {
    omgui_ui_kit::widgets::action(label, if primary { ButtonKind::Accent } else { ButtonKind::Secondary }, on).padding([sp(Sp::Xs), sp(Sp::M)])
}

fn form_view(id: NodeId, form: &Form, active: bool) -> Element<'_, CardMsg> {
    let fields = form.fields.iter().zip(&form.values).zip(&form.errors).enumerate().map(|(i, ((field, value), error))| {
        let set = move |input| CardMsg::Field(id, i, input);
        let field_label = if field.required { format!("{} *", field.label) } else { field.label.clone() };
        let labels = match &field.ty {
            FieldType::Enum { labels, .. } | FieldType::Multi { labels, .. } => labels.as_slice(),
            _ => &[],
        };
        let input: Element<'_, CardMsg> = match value {
            FieldValue::Bool(on) => checkbox(*on, T::Label).label(field.label.as_str()).on_toggle_maybe(active.then_some(move |b| set(FieldInput::Bool(b)))).into(),
            FieldValue::Choice(choice) if active => {
                let items: Vec<PickItem> = labels.iter().enumerate().map(|(idx, l)| PickItem(idx, l.clone())).collect();
                let selected = choice.and_then(|c| items.get(c).cloned());
                select(items, selected, move |item| set(FieldInput::Choice(item.0)), T::Label, |pick| pick.placeholder("Choose…"))
            }
            FieldValue::Choice(choice) => plain(choice.and_then(|c| labels.get(c)).map_or("", String::as_str), T::Body).into(),
            FieldValue::Picks(picks) => column(labels.iter().zip(picks).enumerate().map(|(n, (label, on))| {
                checkbox(*on, T::Label).label(label.as_str()).on_toggle_maybe(active.then_some(move |_| set(FieldInput::Toggle(n)))).into()
            })).spacing(sp(Sp::S)).into(),
            FieldValue::Text(raw) => {
                let input = input(&field.name, raw, T::Label, [sp(Sp::S), sp(Sp::M)]);
                input.on_input_maybe(active.then_some(move |t| set(FieldInput::Text(t)))).on_submit_maybe(active.then_some(CardMsg::Submit(id))).into()
            }
        };
        let caption = |s: String, tone| label(s, T::Caption, tone);
        column![plain(field_label, T::Label)].push(field.description.clone().map(|d| caption(d, Tone::Muted))).push(input).push(error.map(|e| caption(e.to_string(), Tone::Danger))).spacing(sp(Sp::Xs)).into()
    });
    column(fields).spacing(sp(Sp::M)).into()
}

fn mono<'a>(s: &'a str, tone: Tone) -> iced::widget::text::Text<'a> {
    label(s, T::Label, tone).font(tokens().font(T::Mono))
}

#[derive(Clone, PartialEq, Eq)]
struct PickItem(usize, String);
impl std::fmt::Display for PickItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.1) }
}

fn diff_view(body: &str, full: bool) -> Element<'_, CardMsg> {
    let lines = body.lines().filter(|l| !(l.starts_with("diff ") || l.starts_with("index ") || l.starts_with("--- "))).take(if full { usize::MAX } else { PREVIEW_LINES });
    let lines = lines.map(|line| -> Element<'_, CardMsg> {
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
