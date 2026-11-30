//! Editing components: a form view over any [`Form`], a list editor, and the [`Picker`] state.

use super::label;
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Tone};
use crate::kit::theme::{LayoutRole, SpaceRole, TextRole, tokens};
use iced::widget::{button, column, container, row, text_input};
use iced::{Alignment, Element, Fill};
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
