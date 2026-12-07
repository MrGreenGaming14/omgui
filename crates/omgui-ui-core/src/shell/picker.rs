use iced::Alignment::Center;
use iced::widget::{button, column, container, row, space};
use iced::{Element, Length};

use super::Msg;
use crate::app::{App, Message};
use omgui_ui_kit::icons::{Icon, icon};
use omgui_ui_kit::style::{self as kit, ButtonKind, Surface, Tone};
use omgui_ui_kit::theme::{SpaceRole as Sp, TextRole as T, sp, text_size as ts};
use omgui_ui_kit::widgets::{popover, label, plain};

pub struct Choice {
    pub label: String,
    pub detail: Option<String>,
    pub current: bool,
    pub on: Option<Message>,
}

pub fn menu<'a>(choices: Vec<Choice>, two_line: bool, menu_width: f32) -> Element<'a, Message> {
    let rows = choices.into_iter().map(|c| option_row(c.label, c.detail, c.current, two_line, c.on.map(picked)));
    container(column(rows).spacing(sp(Sp::Xs))).padding(kit::surface_padding(Surface::Popup, sp(Sp::Xs))).width(menu_width).style(kit::container(Surface::Popup)).into()
}

pub fn picked(message: Message) -> Message { Message::Shell(Msg::Picked(Box::new(message))) }

pub fn toggle_message(id: &'static str) -> Message { Message::Shell(Msg::TogglePicker(id)) }

pub fn close(app: &mut App) { app.shell.picker = None }

pub fn toggle<'a>(app: &'a App, id: &'static str, content: Element<'a, Message>, compact: bool, menu: Element<'a, Message>) -> Element<'a, Message> {
    let open = app.shell.picker == Some(id);
    let chevron = icon(if open { Icon::ChevronUp } else { Icon::ChevronDown }, ts(T::Caption)).style(kit::tint(Tone::Faint));
    let content = row![content, chevron].spacing(if compact { sp(Sp::Xs) } else { sp(Sp::S) }).align_y(Center);
    let padding = if compact { [sp(Sp::Xs) / 2.0, sp(Sp::Xs)] } else { [sp(Sp::Xs), sp(Sp::S)] };
    let kind = ButtonKind::Tab { active: open };
    let button = button(content).padding(kit::button_padding(kind, padding)).style(kit::button(kind)).on_press(toggle_message(id));
    popover(button, open.then_some(menu)).own_width().on_dismiss(Message::Shell(Msg::PickerClosed)).into()
}

pub fn option_row<'a>(title: String, detail: Option<String>, current: bool, two_line: bool, pick: Option<Message>) -> Element<'a, Message> {
    let detail = detail.map(|d| label(d, T::Caption, Tone::Muted));
    let label = plain(title, T::Body);
    let content = if two_line { row![column![label].push(detail).spacing(sp(Sp::Xs)).width(Length::Fill)] } else { row![label].push(detail).push(space::horizontal()) };
    let content = content.push(current.then(|| icon(Icon::Check, ts(T::Body)))).spacing(sp(Sp::S)).align_y(Center);
    let kind = ButtonKind::Row { selected: current };
    button(content).padding(kit::button_padding(kind, sp(Sp::S))).width(Length::Fill).style(kit::button(kind)).on_press_maybe(pick).into()
}

/// A labelled picker chip (root-implemented, see [`crate::hooks::Hooks::picker`]).
pub fn picker<'a>(app: &'a App, id: &'static str, glyph: Icon, label: String, compact: bool, two_line: bool, choices: Vec<Choice>) -> Element<'a, Message> {
    (crate::hooks::hooks(app).picker)(app, id, glyph, label, compact, two_line, choices)
}
