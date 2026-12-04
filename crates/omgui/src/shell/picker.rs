use omgui_ui_core::shell::picker::*;
use iced::Alignment::Center;
use iced::widget::{row, text};
use iced::Element;

use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::icons::{Icon, icon};
use omgui_ui_kit::style::{self as kit, Tone};
use omgui_ui_kit::text::{EllipsisMode, ellipsize_text};
use omgui_ui_kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, sp, text_size as ts, tokens, width};
use omgui_ui_kit::widgets::plain;

pub fn picker<'a>(app: &'a App, id: &'static str, glyph: Icon, label: String, compact: bool, two_line: bool, choices: Vec<Choice>) -> Element<'a, Message> {
    let menu_width = if two_line { width(LayoutRole::ListWidth) } else { width(LayoutRole::NavWidth) };
    picker_with(app, id, glyph, label, compact, menu(choices, two_line, menu_width))
}

pub fn picker_with<'a>(app: &'a App, id: &'static str, glyph: Icon, label: String, compact: bool, menu: Element<'a, Message>) -> Element<'a, Message> {
    let size = if compact { ts(T::Caption) } else { ts(T::Body) };
    let (label_size, font) = (if compact { ts(T::Caption) } else { ts(T::Label) }, tokens().font(if compact { T::Caption } else { T::Label }));
    let label = if id == "project" { ellipsize_text(&label, omgui_ui_session::chat::bar_width(app) / 3.0 - 2.0 * size - 3.0 * sp(Sp::S), label_size, font, EllipsisMode::End) } else { label };
    let content = row![icon(glyph, size).style(kit::tint(Tone::Muted)), plain(label, T::Body).size(label_size).wrapping(text::Wrapping::None)].spacing(sp(Sp::S)).align_y(Center);
    toggle(app, id, content.into(), compact, menu)
}

