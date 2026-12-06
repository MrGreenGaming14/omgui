use iced::widget::{button, column, container};
use iced::{Color, Element, Fill, Theme};

use omgui_ui_core::app::Message;
use omgui_ui_kit::style::{self, ButtonKind, Surface, Tone};
use omgui_ui_kit::theme::{ColorRole, SpaceRole as S, StyleKey, StyleState, TextRole as T, TokenSet, for_theme, sp};
use omgui_ui_kit::theme::contrast::{luminance, ratio};
use omgui_ui_kit::widgets as w;

const MIN_TEXT_CONTRAST: f32 = 4.5;

pub(super) fn view<'a>(theme: &Theme) -> Element<'a, Message> {
    let t = for_theme(theme);
    let mut solid_ground = t.color(ColorRole::Ground);
    solid_ground.a = 1.0;
    let ground = surface(&t, Surface::Ground, solid_ground);
    let side = surface(&t, Surface::Side, ground);
    let card = surface(&t, Surface::Card, ground);
    let raised = surface(&t, Surface::Raised, card);
    let popup = surface(&t, Surface::Popup, card);
    let focused = t.look(StyleKey { component: "input", part: "field" }, StyleState::Focused);
    let checks = [
        ("Body text on ground", t.color(ColorRole::Text), ground),
        ("Muted text on sidebar", t.color(ColorRole::Text2), side),
        ("Focused input text", focused.fg.unwrap_or(t.color(ColorRole::Text)), focused.bg.map_or(card, |bg| over(bg, card))),
        button_text(&t, "New session text", ButtonKind::NewSession, side),
        button_text(&t, "Selected tab text", ButtonKind::TileTab { active: true }, card),
        button_text(&t, "Send button text", ButtonKind::Accent, raised),
        button_text(&t, "Destructive button text", ButtonKind::Danger, popup),
    ];
    let rows = checks.into_iter().map(|(name, fg, bg)| {
        let fg = over(fg, bg);
        let ratio = ratio(luminance([fg.r, fg.g, fg.b]), luminance([bg.r, bg.g, bg.b]));
        let result = if ratio >= MIN_TEXT_CONTRAST { "Meets 4.5:1" } else { "Below 4.5:1" };
        let swatch = container(w::plain("Sample text", T::Caption).color(fg))
            .width(Fill)
            .padding(sp(S::Xs))
            .style(move |_| container::Style::default().background(bg));
        column![
            w::label(format!("{name}: {ratio:.2}:1 · {result}"), T::Label, Tone::Normal),
            swatch,
        ].spacing(sp(S::Xs)).into()
    });
    w::card(column![
        w::label("Normal-text checks on solid colors. Translucent colors are layered over solid ground, not your wallpaper or gradient.", T::Body, Tone::Muted),
        column(rows).spacing(sp(S::S)),
    ].spacing(sp(S::S))).width(Fill).into()
}

fn surface(t: &TokenSet, surface: Surface, behind: Color) -> Color {
    let bg = t.look(StyleKey { component: "container", part: surface.as_str() }, StyleState::Base).bg;
    bg.map_or(behind, |bg| over(bg, behind))
}

fn button_text(t: &TokenSet, label: &'static str, kind: ButtonKind, behind: Color) -> (&'static str, Color, Color) {
    let look = t.look_with(kind.key(), style::button_state(kind, button::Status::Active));
    let bg = look.bg.map_or(behind, |bg| over(bg, behind));
    (label, look.fg.unwrap_or_else(|| t.color(ColorRole::Text)), bg)
}

/// Composites a themed paint with a known opaque backdrop before measuring it.
fn over(top: Color, back: Color) -> Color {
    let [r, g, b] = omgui_ui_kit::theme::contrast::over([top.r, top.g, top.b, top.a], [back.r, back.g, back.b]);
    omgui_ui_kit::theme::rgb(r, g, b)
}
