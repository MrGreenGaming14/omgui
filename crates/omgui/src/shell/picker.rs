use iced::Alignment::Center;
use iced::widget::{button, column, container, row, space, text};
use iced::{Element, Length};

use super::Msg;
use crate::app::{App, Message};
use crate::kit::icons::{Icon, icon};
use crate::kit::style::{self as kit, ButtonKind, Surface, Tone};
use crate::kit::text::{EllipsisMode, ellipsize_text};
use crate::kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, sp, text_size as ts, tokens, width};
use crate::kit::widgets::{popover, label, plain};

pub struct Choice {
    pub label: String,
    pub detail: Option<String>,
    pub current: bool,
    pub on: Option<Message>,
}

pub fn picker<'a>(app: &'a App, id: &'static str, glyph: Icon, label: String, compact: bool, two_line: bool, choices: Vec<Choice>) -> Element<'a, Message> {
    let menu_width = if two_line { width(LayoutRole::ListWidth) } else { width(LayoutRole::NavWidth) };
    picker_with(app, id, glyph, label, compact, menu(choices, two_line, menu_width))
}

pub fn picker_with<'a>(app: &'a App, id: &'static str, glyph: Icon, label: String, compact: bool, menu: Element<'a, Message>) -> Element<'a, Message> {
    let size = if compact { ts(T::Caption) } else { ts(T::Body) };
    let role = if compact { T::Caption } else { T::Label };
    let (label_size, font) = (ts(role), tokens().font(role));
    let label = if id == "project" { ellipsize_text(&label, crate::chat::bar_width(app) / 3.0 - 2.0 * size - 3.0 * sp(Sp::S), label_size, font, EllipsisMode::End) } else { label };
    let content = row![icon(glyph, size).style(kit::tint(Tone::Muted)), plain(label, role).wrapping(text::Wrapping::None)].spacing(sp(Sp::S)).align_y(Center);
    toggle(app, id, content.into(), compact, menu)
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

fn option_row<'a>(title: String, detail: Option<String>, current: bool, two_line: bool, pick: Option<Message>) -> Element<'a, Message> {
    let detail = detail.map(|d| label(d, T::Caption, Tone::Muted));
    let label = plain(title, T::Body);
    let content = if two_line { row![column![label].push(detail).spacing(sp(Sp::Xs)).width(Length::Fill)] } else { row![label].push(detail).push(space::horizontal()) };
    let content = content.push(current.then(|| icon(Icon::Check, ts(T::Body)))).spacing(sp(Sp::S)).align_y(Center);
    let kind = ButtonKind::Row { selected: current };
    button(content).padding(kit::button_padding(kind, sp(Sp::S))).width(Length::Fill).style(kit::button(kind)).on_press_maybe(pick).into()
}
