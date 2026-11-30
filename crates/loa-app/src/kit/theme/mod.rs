//! The token layer: named roles, the built-in token sets, the theme table, and the active set
//! that style recipes read.

mod builtin;
#[cfg(test)]
mod tests;
mod tokens;

pub use tokens::{Look, Paint, StyleKey, StyleSpec, StyleStates, TokenSet, TokenValue};

use iced::Theme;
use loa_settings::app::Appearance;
use loa_util::error::{Errc, Error};
use std::sync::{Arc, LazyLock, RwLock};

/// Declares role enums with stable dotted names used by overrides (`color.accent`, `space.m`).
macro_rules! roles {
    ($($name:ident { $($v:ident = $s:literal),+ $(,)? })+) => {$(loa_util::str_enum! { pub $name { $($v => $s),+ } })+};
}

roles! {
    ColorRole {
        Ground = "ground", Side = "side", Card = "card", Raised = "raised", Hover = "hover", Selected = "selected",
        Line = "line", LineStrong = "line.strong", Text = "text", Text2 = "text.2", Text3 = "text.3", Accent = "accent",
        OnAccent = "on.accent", Ok = "ok", Warn = "warn", Danger = "danger", AddedBg = "diff.added", RemovedBg = "diff.removed",
        CursorRing = "cursor.ring", Scrim = "scrim", Shadow = "shadow",
        Term0 = "term.0", Term1 = "term.1", Term2 = "term.2", Term3 = "term.3", Term4 = "term.4", Term5 = "term.5",
        Term6 = "term.6", Term7 = "term.7", Term8 = "term.8", Term9 = "term.9", Term10 = "term.10", Term11 = "term.11",
        Term12 = "term.12", Term13 = "term.13", Term14 = "term.14", Term15 = "term.15",
    }
    TextRole { Title = "title", Heading = "heading", Body = "body", Label = "label", Caption = "caption", Mono = "mono" }
    SpaceRole { Xs = "xs", S = "s", M = "m", L = "l", Xl = "xl", Gutter = "gutter" }
    RadiusRole { Pill = "pill", Chip = "chip", Row = "row", Card = "card", Dot = "dot" }
    AlphaRole { Muted = "muted", Disabled = "disabled", Tint = "tint", Hover = "hover" }
    LayoutRole {
        ComposerWidth = "composer.width", NavWidth = "nav.width", ListWidth = "list.width",
        PopupWidth = "popup.width", ContentWidth = "content.width", LabelColumn = "label.column",
        ComposerInset = "composer.inset", MainWidth = "main.width", MainHeight = "main.height",
        WindowWidth = "window.width", WindowHeight = "window.height", DialogWidth = "dialog.width",
        DetachWidth = "detach.width", DetachHeight = "detach.height", TallHeight = "tall.height",
        MinWidth = "min.width", MinHeight = "min.height",
    }
}

loa_util::str_enum! {
    /// Light or dark.
    pub Variant { Light => "light", Dark => "dark" }
}

loa_util::str_enum! {
    /// Interaction state a [`StyleSpec`] applies to.
    pub StyleState { Base => "base", Hover => "hover", Pressed => "pressed", Selected => "selected", Disabled => "disabled" }
}

impl ColorRole {
    /// The ANSI colour `n` (0..16) of the terminal.
    pub fn term(n: usize) -> Self { Self::ALL[Self::Term0 as usize + n.min(15)] }
}

/// The themes a config may name: `(id, label, variants offered)`.
pub const THEMES: &[(&str, &str, &[Variant])] = &[("dark", "Dark", &[Variant::Dark]), ("light", "Light", &[Variant::Light]), ("system", "System", &[Variant::Dark, Variant::Light])];

/// The tokens `a` asks for in `preferred` lightness with its overrides applied. An unknown theme
/// falls back to `system`; every failure is returned beside the tokens.
pub fn resolve(a: &Appearance, preferred: Variant) -> (TokenSet, Vec<Error>) {
    let mut errors = Vec::new();
    let variant = match THEMES.iter().find(|(id, ..)| *id == a.theme.as_str()) {
        Some((_, _, offered)) if !offered.contains(&preferred) => offered[0],
        Some(_) => preferred,
        None => {
            errors.push(Error::new(Errc::NotFound, format!("unknown theme `{}`", a.theme.as_str())));
            preferred
        }
    };
    let mut set = (*builtin::tokens(variant)).clone();
    errors.extend(set.apply_table(&a.overrides));
    (set, errors)
}

static ACTIVE: LazyLock<RwLock<(u64, Arc<TokenSet>)>> = LazyLock::new(|| RwLock::new((0, builtin::tokens(Variant::Dark))));

/// The shipped token set of `v`.
pub fn builtin_tokens(v: Variant) -> Arc<TokenSet> { builtin::tokens(v) }

/// The active token set.
pub fn tokens() -> Arc<TokenSet> { ACTIVE.read().unwrap_or_else(|e| e.into_inner()).1.clone() }

/// The active `r` spacing.
pub fn sp(r: SpaceRole) -> f32 { tokens().space(r) }

/// Left and right padding of the active `r` spacing.
pub fn pad_x(r: SpaceRole) -> iced::Padding { iced::Padding::ZERO.left(sp(r)).right(sp(r)) }

/// Top and bottom padding of the active `r` spacing.
pub fn pad_y(r: SpaceRole) -> iced::Padding { iced::Padding::ZERO.top(sp(r)).bottom(sp(r)) }

/// The active `r` text size.
pub fn text_size(r: TextRole) -> f32 { tokens().text(r) }

/// The active `r` layout width.
pub fn width(r: LayoutRole) -> f32 { tokens().layout(r) }

/// Bumped by every [`set_active`]; caches compare it to know when to rebuild.
pub fn generation() -> u64 { ACTIVE.read().unwrap_or_else(|e| e.into_inner()).0 }

/// Makes `t` the active set and returns the new generation.
pub fn set_active(t: TokenSet) -> u64 {
    let mut active = ACTIVE.write().unwrap_or_else(|e| e.into_inner());
    *active = (active.0 + 1, Arc::new(t));
    active.0
}

/// The tokens behind `theme`: the active set when it built `theme`, else the builtin set of the
/// same lightness (tests and iced's stock themes).
pub fn for_theme(theme: &Theme) -> Arc<TokenSet> {
    let active = tokens();
    if active.palette() == theme.palette() { return active }
    builtin::tokens(if theme.extended_palette().is_dark { Variant::Dark } else { Variant::Light })
}

/// Card and token colors of pasted images in the composer, by image number.
pub const IMAGE_COLORS: [iced::Color; 5] = [
    iced::Color::from_rgb8(0xff, 0xa6, 0x57),
    iced::Color::from_rgb8(0x79, 0xc0, 0xff),
    iced::Color::from_rgb8(0xc6, 0x9c, 0xff),
    iced::Color::from_rgb8(0x7e, 0xe7, 0x87),
    iced::Color::from_rgb8(0xff, 0x7b, 0xb0),
];

/// The composer's `@` mention color.
pub const MENTION: iced::Color = iced::Color::from_rgb8(0x79, 0xc0, 0xff);

/// Maps Iced Markdown's fixed Base16 Ocean syntax colors to the active theme roles.
pub fn syntax_color(color: iced::Color, tokens: &TokenSet) -> iced::Color {
    let role = match color.into_rgba8() {
        [0x65, 0x73, 0x7e, _] => ColorRole::Text3,
        [0xbf, 0x61, 0x6a, _] => ColorRole::Term1,
        [0xa3, 0xbe, 0x8c, _] => ColorRole::Term2,
        [0xeb, 0xcb, 0x8b, _] => ColorRole::Term3,
        [0x8f, 0xa1, 0xb3, _] => ColorRole::Term4,
        [0xb4, 0x8e, 0xad, _] => ColorRole::Term5,
        [0x96, 0xb5, 0xb4, _] => ColorRole::Term6,
        [0xd0, 0x87, 0x70, _] | [0xab, 0x79, 0x67, _] => ColorRole::Warn,
        _ => ColorRole::Text,
    };
    tokens.color(role)
}

/// A color from computed components (the composer's keyword gradients).
pub fn rgb(r: f32, g: f32, b: f32) -> iced::Color { iced::Color::from_rgb(r, g, b) }
