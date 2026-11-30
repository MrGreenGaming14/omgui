//! Editing components: a form view over any [`Form`], a list editor, the [`Picker`] state, and the fields, buttons and
//! sections forms are built of.

use super::{label, section_header};
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{LayoutRole, RadiusRole, SpaceRole, TextRole, sp, text_size, tokens, width};
use iced::widget::{Space, button, center, checkbox, column, container, pick_list, row, scrollable, text, text_editor, text_input};
use iced::{Alignment, Element, Fill, Length};
use std::collections::BTreeMap;

/// One editable field of a [`Form`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub placeholder: &'static str,
}

/// Anything editable as labelled text fields (settings drafts, host limits).
pub trait Form {
    fn fields(&self) -> &[Field];
    fn get(&self, key: &str) -> String;
    fn set(&mut self, key: &str, value: &str) -> Result<(), String>;
}

/// Labelled inputs for every field of `form`, with `errors` under their fields; Enter sends `on_submit`.
pub fn form_view<'a, M: Clone + 'a>(form: &'a dyn Form, errors: &BTreeMap<&'static str, String>, on_edit: impl Fn(&'static str, String) -> M + 'a, on_submit: Option<M>) -> Element<'a, M> {
    let (t, on_edit) = (tokens(), std::rc::Rc::new(on_edit));
    let rows = form.fields().iter().map(|f| {
        let on_edit = on_edit.clone();
        let input = text_input(f.placeholder, &form.get(f.key)).on_input(move |v| on_edit(f.key, v)).on_submit_maybe(on_submit.clone()).style(style::input);
        let mut field = column![input.padding(t.space(SpaceRole::S))];
        if let Some(e) = errors.get(f.key) { field = field.push(label(e.clone(), TextRole::Caption, Tone::Danger)) }
        let name = container(label(f.label, TextRole::Label, Tone::Muted)).width(t.layout(LayoutRole::LabelColumn));
        row![name, field.width(Fill)].spacing(t.space(SpaceRole::M)).align_y(Alignment::Center).into()
    });
    column(rows).spacing(t.space(SpaceRole::S)).into()
}

/// Rows of `items` with a remove button each (and up and down buttons with `on_move`), then an
/// input that adds `draft`.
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
    let remove = |i| button(tinted(Icon::X, TextRole::Caption, Tone::Muted)).style(style::button(ButtonKind::Ghost)).on_press(on_remove(i));
    let rows = items.iter().enumerate().map(|(i, it)| {
        let moves = on_move.map(|on| reorder(i, items.len(), on));
        row![label(show(it), TextRole::Body, Tone::Normal).width(Fill)].push(moves).push(remove(i)).align_y(Alignment::Center).into()
    });
    let input = text_input("", draft).on_input(on_draft).on_submit(on_add.clone()).style(style::input).padding(t.space(SpaceRole::S));
    let add = button(tinted(Icon::Plus, TextRole::Body, Tone::Normal)).style(style::button(ButtonKind::Secondary)).on_press(on_add);
    column(rows).push(row![input, add].spacing(t.space(SpaceRole::S))).spacing(t.space(SpaceRole::Xs)).into()
}

/// Up and down buttons for row `index` of `len`, each disabled at its end; `on_move(from, to)`.
pub fn reorder<'a, M: Clone + 'a>(index: usize, len: usize, on_move: &dyn Fn(usize, usize) -> M) -> Element<'a, M> {
    let arrow = |icon, to: Option<usize>| button(tinted(icon, TextRole::Caption, Tone::Muted)).style(style::button(ButtonKind::Ghost)).on_press_maybe(to.map(|to| on_move(index, to)));
    row![arrow(Icon::ChevronUp, index.checked_sub(1)), arrow(Icon::ChevronDown, (index + 1 < len).then_some(index + 1))].into()
}

/// A picker's options, the selected one and whether its menu is open.
#[derive(Clone, Debug, Default)]
pub struct Picker<T> {
    pub options: Vec<T>,
    pub selected: Option<usize>,
    pub open: bool,
}

/// A centered muted line standing in for a page that is loading or could not be read.
pub fn status<'a, M: 'a>(message: &'a str) -> Element<'a, M> { center(label(message, TextRole::Label, Tone::Muted)).into() }

/// A text button in `kind`, disabled without `on`.
pub fn action<'a, M: Clone + 'a>(s: impl text::IntoFragment<'a>, kind: ButtonKind, on: Option<M>) -> button::Button<'a, M> {
    button(text(s).size(text_size(TextRole::Label))).padding([sp(SpaceRole::Xs), sp(SpaceRole::S)]).style(style::button(kind)).on_press_maybe(on)
}

/// A small round status light in `tone`.
pub fn dot<'a, M: 'a>(tone: Tone) -> Element<'a, M> {
    let d = sp(SpaceRole::Xs) + 2.0;
    container(Space::new()).width(d).height(d).style(style::fill(tone.role(), tokens().radius(RadiusRole::Dot))).into()
}

/// A text input in the kit look.
pub fn field<'a, M: Clone + 'a>(placeholder: &str, value: &str, on_input: impl Fn(String) -> M + 'a) -> text_input::TextInput<'a, M> {
    text_input(placeholder, value).on_input(on_input).size(text_size(TextRole::Body)).padding(sp(SpaceRole::Xs)).style(style::input)
}

/// `content` after a muted label in the label column.
pub fn labeled<'a, M: 'a>(name: impl text::IntoFragment<'a>, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    let name = container(label(name, TextRole::Label, Tone::Muted)).width(width(LayoutRole::LabelColumn));
    row![name, content.into()].spacing(sp(SpaceRole::M)).align_y(Alignment::Center).into()
}

/// A pick list in the kit look.
pub fn pick<'a, T, L, M>(options: L, selected: Option<T>, placeholder: &str, on: impl Fn(T) -> M + 'a) -> Element<'a, M>
where
    T: ToString + PartialEq + Clone + 'a,
    L: std::borrow::Borrow<[T]> + 'a,
    M: Clone + 'a,
{
    pick_list(options, selected, on).placeholder(placeholder).text_size(text_size(TextRole::Label)).padding([sp(SpaceRole::Xs), sp(SpaceRole::S)]).style(style::pick).into()
}

pub fn check<'a, M: Clone + 'a>(on: bool, s: impl text::IntoFragment<'a>, toggle: impl Fn(bool) -> M + 'a) -> Element<'a, M> {
    checkbox(on).label(s).size(text_size(TextRole::Body)).text_size(text_size(TextRole::Label)).style(style::check).on_toggle(toggle).into()
}

/// A headed section of a screen; with `icon`, a lighter head of the icon and the title.
pub fn section<'a, M: 'a>(icon: Option<Icon>, title: impl text::IntoFragment<'a>, body: impl Into<Element<'a, M>>) -> Element<'a, M> {
    let head = if let Some(icon) = icon { row![tinted(icon, TextRole::Body, Tone::Muted), label(title, TextRole::Label, Tone::Normal)].spacing(sp(SpaceRole::S)).align_y(Alignment::Center).into() } else { section_header(title, []) };
    column![head, body.into()].spacing(sp(SpaceRole::S)).into()
}

/// Problems in a danger box, one per line.
pub fn errors<'a, M: 'a>(lines: impl IntoIterator<Item = String>) -> Element<'a, M> {
    let lines = column(lines.into_iter().map(|l| label(l, TextRole::Label, Tone::Danger).into())).spacing(sp(SpaceRole::Xs));
    container(lines).padding(sp(SpaceRole::S)).width(Fill).style(style::container(Surface::ErrorBox)).into()
}

/// A screen body in a scroller.
pub fn scroll<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    scrollable(container(content).padding(sp(SpaceRole::M)).width(Fill)).style(style::scrollbar(false)).height(Fill).into()
}

/// A text editor in the kit look, a list's height tall; read only without `on`.
pub fn editor<'a, M: Clone + 'a>(content: &'a text_editor::Content, placeholder: &'a str, on: Option<impl Fn(text_editor::Action) -> M + 'a>) -> Element<'a, M> {
    let editor = text_editor(content).placeholder(placeholder).size(text_size(TextRole::Body)).padding(sp(SpaceRole::S));
    let editor = match on {
        Some(on) => editor.on_action(on),
        None => editor,
    };
    editor.height(Length::Fixed(width(LayoutRole::ListWidth))).style(style::editor).into()
}
