use super::NativeTheme;
use crate::{style, theme::{SpaceRole, TextRole, sp, tokens}};
use iced::advanced::text::highlighter::PlainText;
use iced::widget::{self as w, text::LineHeight, text_editor};
use iced::{Element, Padding};
use std::borrow::Borrow;

pub fn input<'a, M: Clone + 'a>(placeholder: &str, value: &str, role: TextRole, padding: impl Into<Padding>) -> w::TextInput<'a, M> {
    let t = tokens();
    w::text_input(placeholder, value).font(t.font(role)).size(t.text(role)).line_height(LineHeight::Relative(t.line_height))
        .padding(style::input_padding(padding)).style(style::input)
}

pub fn input_bare<'a, M: Clone + 'a>(placeholder: &str, value: &str, role: TextRole, padding: impl Into<Padding>) -> w::TextInput<'a, M> {
    let t = tokens();
    w::text_input(placeholder, value).font(t.font(role)).size(t.text(role)).line_height(LineHeight::Relative(t.line_height))
        .padding(style::input_bare_padding(padding)).style(style::input_bare)
}

pub fn editor_field<'a, M: Clone + 'a>(content: &'a text_editor::Content, size: TextRole, font: TextRole, padding: impl Into<Padding>) -> w::TextEditor<'a, PlainText, M> {
    let t = tokens();
    w::text_editor(content).font(t.font(font)).size(t.text(size)).line_height(LineHeight::Relative(t.line_height))
        .padding(style::editor_padding(padding)).style(style::editor)
}

pub fn checkbox<'a, M: Clone + 'a>(on: bool, role: TextRole) -> w::Checkbox<'a, M> {
    let t = tokens();
    w::checkbox(on).font(t.font(role)).size(t.text(TextRole::Body)).text_size(t.text(role)).text_line_height(LineHeight::Relative(t.line_height))
        .spacing(t.space(SpaceRole::S)).style(style::check)
}

pub fn radio<'a, V: Copy + Eq, M: Clone + 'a>(label: impl Into<String>, value: V, selected: Option<V>, on: impl FnOnce(V) -> M) -> w::Radio<'a, M> {
    let t = tokens();
    let role = TextRole::Label;
    w::radio(label, value, selected, on).font(t.font(role)).size(t.text(TextRole::Body)).text_size(t.text(role)).text_line_height(LineHeight::Relative(t.line_height))
        .spacing(t.space(SpaceRole::S)).style(style::radio)
}

pub fn toggler<'a, M: Clone + 'a>(on: bool) -> w::Toggler<'a, M> {
    let t = tokens();
    let role = TextRole::Label;
    w::toggler(on).font(t.font(role)).size(t.text(TextRole::Heading)).text_size(t.text(role)).text_line_height(LineHeight::Relative(t.line_height))
        .spacing(t.space(SpaceRole::S)).style(style::toggler)
}

pub fn scrollable<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> w::Scrollable<'a, M> {
    let width = super::scrollbar_width();
    let bar = w::scrollable::Scrollbar::new().width(width).scroller_width(width);
    w::scrollable(content).direction(w::scrollable::Direction::Vertical(bar)).style(style::scrollbar)
}

pub fn select<'a, T, L, M>(options: L, selected: Option<T>, on: impl Fn(T) -> M + 'a, role: TextRole,
    configure: impl FnOnce(w::PickList<'a, T, L, T, M, NativeTheme>) -> w::PickList<'a, T, L, T, M, NativeTheme>,
) -> Element<'a, M>
where
    T: ToString + PartialEq + Clone + 'a,
    L: Borrow<[T]> + 'a,
    M: Clone + 'a,
{
    let t = tokens();
    let padding = style::pick_padding([sp(SpaceRole::Xs), sp(SpaceRole::S)]);
    let pick = w::pick_list(options, selected, on).font(t.font(role)).text_size(t.text(role)).text_line_height(LineHeight::Relative(t.line_height)).padding(padding);
    NativeTheme::wrap(configure(pick))
}
