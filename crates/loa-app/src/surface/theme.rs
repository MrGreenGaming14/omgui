//! The Surfaces tab's looks, read from kit tokens, and the icon and title of each provider.

use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{ColorRole as C, SpaceRole as Sp, TextRole, Variant, builtin_tokens, pad_x, sp, text_size, tokens};
use crate::kit::widgets::label;
use iced::widget::{Button, TextInput, button, container, svg::Svg, text, text_input};
use iced::{Element, Fill, Padding, Theme};
use loa_contracts::surface::SurfaceMode;
use loa_surfaces::docs::{DocPalette, SERVER_NAME as DOCUMENTS, raster::Color};

/// Provider names of the built-in surface servers.
pub const BROWSER: &str = "browser";
pub const VM: &str = "vm";
pub const MCP: &str = "mcp";

/// The icon and launcher title of `provider`'s surfaces; providers without one (MCP servers) go by `mode`.
pub fn kind(provider: &str, mode: SurfaceMode) -> (Icon, &'static str) {
    match (provider, mode) {
        (BROWSER, _) => (Icon::Globe, "Browser"),
        (DOCUMENTS, _) | (_, SurfaceMode::Document) => (Icon::FileText, "Document"),
        (VM, _) => (Icon::Monitor, "VM or desktop (VNC)"),
        (MCP, _) => (Icon::Wrench, "From MCP servers"),
        _ => (Icon::Square, ""),
    }
}

/// Row and field text.
pub fn body<'a>(s: impl text::IntoFragment<'a>) -> text::Text<'a> { label(s, TextRole::Label, Tone::Normal) }

/// Hints and captions.
pub fn hint<'a>(s: impl text::IntoFragment<'a>) -> text::Text<'a> { label(s, TextRole::Caption, Tone::Muted) }

/// Problems the user can act on.
pub fn warning<'a>(s: impl text::IntoFragment<'a>) -> text::Text<'a> { label(s, TextRole::Caption, Tone::Warn) }

/// A one-line badge, e.g. the codec and latency of a pixel tab.
pub fn chip<'a, M: 'a>(s: impl text::IntoFragment<'a>, tone: Tone) -> Element<'a, M> {
    container(label(s, TextRole::Caption, tone).wrapping(text::Wrapping::None)).padding(pad_x(Sp::Xs)).style(style::container(Surface::Badge)).into()
}

/// A muted icon at body size.
pub fn icon<'a>(icon: Icon) -> Svg<'a, Theme> { tinted(icon, TextRole::Body, Tone::Muted) }

/// Padding of fields and form buttons.
pub fn field_padding() -> Padding { Padding::from([sp(Sp::Xs), sp(Sp::S)]) }

pub fn field<'a, M: Clone + 'a>(placeholder: &str, value: &str, on_input: impl Fn(String) -> M + 'a) -> TextInput<'a, M> {
    text_input(placeholder, value).on_input(on_input).size(text_size(TextRole::Label)).padding(field_padding()).style(style::input)
}

/// The action button of a form.
pub fn action<'a, M: Clone + 'a>(s: &'a str, on: Option<M>) -> Button<'a, M> {
    button(text(s).size(text_size(TextRole::Label))).on_press_maybe(on).padding([sp(Sp::Xs), sp(Sp::M)]).style(style::button(ButtonKind::Accent))
}

/// One option of a choice row, highlighted while `selected`.
pub fn choice<'a, M: Clone + 'a>(s: &'a str, selected: bool, on: Option<M>) -> Button<'a, M> {
    button(text(s).size(text_size(TextRole::Caption))).on_press_maybe(on).padding(pad_x(Sp::S)).style(style::button(ButtonKind::Row { selected }))
}

/// A full-width list row.
pub fn list_row<'a, M: Clone + 'a>(content: impl Into<Element<'a, M>>, on: M) -> Button<'a, M> {
    button(content).on_press(on).width(Fill).padding(field_padding()).style(style::button(ButtonKind::Row { selected: false }))
}

/// Light paper colors in either theme.
pub fn document_palette() -> DocPalette {
    let active = tokens();
    let t = if active.is_dark() { builtin_tokens(Variant::Light) } else { active };
    let [page, text, rule, grid, header, header_text] =
        [C::Card, C::Text, C::Text3, C::Line, C::Hover, C::Text2].map(|role| Color(t.color(role).into_rgba8()));
    DocPalette { page, text, rule, grid, header, header_text }
}
