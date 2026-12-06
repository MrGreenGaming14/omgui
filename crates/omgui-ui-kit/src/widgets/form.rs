use super::{button_icon, label, plain, section_header, surface_foreground_overridden};
use crate::icons::{Icon, tinted};
use crate::style::{self, ButtonKind, Surface, Tone};
use crate::theme::{LayoutRole, RadiusRole, SpaceRole, TextRole, sp, text_size, tokens, width};
use iced::widget::{Space, button, center, checkbox, column, container, pick_list, row, scrollable, text, text_editor, text_input};
use iced::{Alignment, Element, Fill, Length};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub placeholder: &'static str,
}

pub trait Form {
    fn fields(&self) -> &[Field];
    fn get(&self, key: &str) -> String;
    fn set(&mut self, key: &str, value: &str) -> Result<(), String>;
}

pub fn form_view<'a, M: Clone + 'a>(form: &'a dyn Form, errors: &BTreeMap<&'static str, String>, on_edit: impl Fn(&'static str, String) -> M + 'a, on_submit: Option<M>) -> Element<'a, M> {
    let (t, on_edit) = (tokens(), std::rc::Rc::new(on_edit));
    let rows = form.fields().iter().map(|f| {
        let on_edit = on_edit.clone();
        let input = text_input(f.placeholder, &form.get(f.key)).on_input(move |v| on_edit(f.key, v)).on_submit_maybe(on_submit.clone()).font(t.font(TextRole::Body)).style(style::input);
        let mut field = column![input.padding(style::input_padding(t.space(SpaceRole::S)))];
        if let Some(e) = errors.get(f.key) { field = field.push(label(e.clone(), TextRole::Caption, Tone::Danger)) }
        let name = container(label(f.label, TextRole::Label, Tone::Muted)).width(t.layout(LayoutRole::LabelColumn));
        row![name, field.width(Fill)].spacing(t.space(SpaceRole::M)).align_y(Alignment::Center).into()
    });
    column(rows).spacing(t.space(SpaceRole::S)).into()
}

pub fn list_editor<'a, T, M: Clone + 'a>(
    items: &'a [T],
    show: impl Fn(&T) -> String,
    on_remove: impl Fn(usize) -> M,
    on_move: Option<&dyn Fn(usize, usize) -> M>,
    draft: &'a str,
    on_draft: impl Fn(String) -> M + 'a,
    on_add: M,
) -> Element<'a, M> {
    let t = tokens();
    let remove = |i| form_icon(Icon::X, TextRole::Caption, Tone::Muted, ButtonKind::Ghost).on_press(on_remove(i));
    let rows = items.iter().enumerate().map(|(i, it)| {
        let moves = on_move.map(|on| reorder(i, items.len(), on));
        row![label(show(it), TextRole::Body, Tone::Normal).width(Fill)].push(moves).push(remove(i)).align_y(Alignment::Center).into()
    });
    let input = text_input("", draft).on_input(on_draft).on_submit(on_add.clone()).font(t.font(TextRole::Body)).style(style::input).padding(style::input_padding(t.space(SpaceRole::S)));
    let add = form_icon(Icon::Plus, TextRole::Body, Tone::Normal, ButtonKind::Secondary).on_press(on_add);
    column(rows).push(row![input, add].spacing(t.space(SpaceRole::S))).spacing(t.space(SpaceRole::Xs)).into()
}

pub fn reorder<'a, M: Clone + 'a>(index: usize, len: usize, on_move: &dyn Fn(usize, usize) -> M) -> Element<'a, M> {
    let arrow = |icon, to: Option<usize>| form_icon(icon, TextRole::Caption, Tone::Muted, ButtonKind::Ghost).on_press_maybe(to.map(|to| on_move(index, to)));
    row![arrow(Icon::ChevronUp, index.checked_sub(1)), arrow(Icon::ChevronDown, (index + 1 < len).then_some(index + 1))].into()
}

fn form_icon<'a, M: 'a>(icon: Icon, role: TextRole, tone: Tone, kind: ButtonKind) -> button::Button<'a, M> {
    button(button_icon(icon, role, tone, kind)).style(style::button(kind)).padding(style::button_padding(kind, button::DEFAULT_PADDING))
}

pub fn move_item<T>(items: &mut Vec<T>, from: usize, to: usize) { if from < items.len() && to < items.len() { let item = items.remove(from); items.insert(to, item); } }

pub fn confirm<'a, M: Clone + 'a>(question: impl text::IntoFragment<'a>, yes: &'a str, no: &'a str, on_yes: Option<M>, on_cancel: M) -> Element<'a, M> {
    row![label(question, TextRole::Caption, Tone::Danger), Space::new().width(Fill), action(no, ButtonKind::Ghost, Some(on_cancel)), action(yes, ButtonKind::Danger, on_yes)]
        .spacing(sp(SpaceRole::S))
        .align_y(Alignment::Center)
        .into()
}

pub fn status<'a, M: 'a>(message: &'a str) -> Element<'a, M> { center(label(message, TextRole::Label, Tone::Muted)).into() }

pub fn action<'a, M: Clone + 'a>(s: impl text::IntoFragment<'a>, kind: ButtonKind, on: Option<M>) -> button::Button<'a, M> {
    button(plain(s, TextRole::Label)).padding(style::button_padding(kind, [sp(SpaceRole::Xs), sp(SpaceRole::S)])).style(style::button(kind)).on_press_maybe(on)
}

pub fn dot<'a, M: 'a>(tone: Tone) -> Element<'a, M> {
    let d = sp(SpaceRole::Xs) + 2.0;
    container(Space::new()).width(d).height(d).style(style::fill(tone.role(), tokens().radius(RadiusRole::Dot))).into()
}

pub fn field<'a, M: Clone + 'a>(placeholder: &str, value: &str, on_input: impl Fn(String) -> M + 'a) -> text_input::TextInput<'a, M> {
    text_input(placeholder, value).on_input(on_input).size(text_size(TextRole::Body)).font(tokens().font(TextRole::Body)).padding(style::input_padding(sp(SpaceRole::Xs))).style(style::input)
}

pub fn labeled<'a, M: 'a>(name: impl text::IntoFragment<'a>, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    let name = container(label(name, TextRole::Label, Tone::Muted)).width(width(LayoutRole::LabelColumn));
    row![name, content.into()].spacing(sp(SpaceRole::M)).align_y(Alignment::Center).into()
}

pub fn pick<'a, T, L, M>(options: L, selected: Option<T>, placeholder: &str, on: impl Fn(T) -> M + 'a) -> Element<'a, M>
where
    T: ToString + PartialEq + Clone + 'a,
    L: std::borrow::Borrow<[T]> + 'a,
    M: Clone + 'a,
{
    pick_list(options, selected, on).placeholder(placeholder).text_size(text_size(TextRole::Label)).font(tokens().font(TextRole::Label)).padding(style::pick_padding([sp(SpaceRole::Xs), sp(SpaceRole::S)])).style(style::pick).into()
}

pub fn check<'a, M: Clone + 'a>(on: bool, s: impl text::IntoFragment<'a>, toggle: impl Fn(bool) -> M + 'a) -> Element<'a, M> {
    checkbox(on).label(s).size(text_size(TextRole::Body)).text_size(text_size(TextRole::Label)).font(tokens().font(TextRole::Label)).style(style::check).on_toggle(toggle).into()
}

pub fn section<'a, M: 'a>(icon: Option<Icon>, title: impl text::IntoFragment<'a>, body: impl Into<Element<'a, M>>) -> Element<'a, M> {
    let head = if let Some(icon) = icon { row![tinted(icon, TextRole::Body, Tone::Muted), label(title, TextRole::Label, Tone::Normal)].spacing(sp(SpaceRole::S)).align_y(Alignment::Center).into() } else { section_header(title, []) };
    column![head, body.into()].spacing(sp(SpaceRole::S)).into()
}

pub fn errors<'a, M: 'a>(lines: impl IntoIterator<Item = String>) -> Element<'a, M> {
    let inherits = surface_foreground_overridden(Surface::ErrorBox);
    let lines = column(lines.into_iter().map(|l| {
        if inherits { plain(l, TextRole::Label) } else { label(l, TextRole::Label, Tone::Danger) }.into()
    })).spacing(sp(SpaceRole::Xs));
    container(lines).padding(style::surface_padding(Surface::ErrorBox, sp(SpaceRole::S))).width(Fill).style(style::container(Surface::ErrorBox)).into()
}

pub fn scroll<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    scrollable(container(content).padding(sp(SpaceRole::M)).width(Fill)).style(style::scrollbar).height(Fill).into()
}

pub fn editor<'a, M: Clone + 'a>(content: &'a text_editor::Content, placeholder: &'a str, on: Option<impl Fn(text_editor::Action) -> M + 'a>) -> Element<'a, M> {
    let editor = text_editor(content).placeholder(placeholder).size(text_size(TextRole::Body)).font(tokens().font(TextRole::Body)).padding(style::editor_padding(sp(SpaceRole::S)));
    let editor = match on {
        Some(on) => editor.on_action(on),
        None => editor,
    };
    editor.height(Length::Fixed(width(LayoutRole::ListWidth))).style(style::editor).into()
}
