mod builtin;
#[cfg(test)]
mod tests;
mod tokens;
mod user;

pub use tokens::{Look, Paint, StyleKey, StyleSpec, StyleStates, TokenSet, TokenValue, family, hex_string, override_value, set_override};
pub use user::{UserTheme, delete_theme, is_user_theme, save_as_theme, scan_themes, theme_choices, themes_stamp, user_themes};

use iced::Theme;
use omgui_settings::app::Appearance;
use omgui_util::error::{Errc, Error};
use std::sync::Arc;
#[cfg(not(test))]
use std::sync::{LazyLock, RwLock};
#[cfg(test)]
use std::cell::RefCell;

macro_rules! roles {
    ($($name:ident { $($v:ident = $s:literal),+ $(,)? })+) => {$(omgui_util::str_enum! { pub $name { $($v => $s),+ } })+};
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
        MinWidth = "min.width", MinHeight = "min.height", BarHeight = "bar.height",
    }
}

omgui_util::str_enum! {
    pub Variant { Light => "light", Dark => "dark" }
}

omgui_util::str_enum! {
    pub StyleState { Base => "base", Hover => "hover", Pressed => "pressed", Selected => "selected", Disabled => "disabled" }
}

impl ColorRole {
    pub fn term(n: usize) -> Self { Self::ALL[Self::Term0 as usize + n.min(15)] }
}

pub const THEMES: &[(&str, &str, &[Variant])] = &[("dark", "Dark", &[Variant::Dark]), ("light", "Light", &[Variant::Light]), ("system", "System", &[Variant::Dark, Variant::Light])];

pub fn resolve(a: &Appearance, preferred: Variant) -> (TokenSet, Vec<Error>) {
    let mut errors = Vec::new();
    let id = a.theme.as_str();
    let mut set = if let Some(theme) = user_themes().into_iter().find(|t| t.id == id) {
        let mut base = (*builtin::tokens(theme.base)).clone();
        errors.extend(base.apply_table(&theme.table));
        base
    } else {
        let variant = match THEMES.iter().find(|(tid, ..)| *tid == id) {
            Some((_, _, offered)) if !offered.contains(&preferred) => offered[0],
            Some(_) => preferred,
            None => {
                errors.push(Error::new(Errc::NotFound, format!("unknown theme `{id}`")));
                preferred
            }
        };
        (*builtin::tokens(variant)).clone()
    };
    errors.extend(set.apply_table(&a.overrides));
    (set, errors)
}

#[cfg(test)]
thread_local! {
    static ACTIVE: RefCell<(u64, Arc<TokenSet>)> = RefCell::new((0, builtin::tokens(Variant::Dark)));
}

#[cfg(not(test))]
static ACTIVE: LazyLock<RwLock<(u64, Arc<TokenSet>)>> = LazyLock::new(|| RwLock::new((0, builtin::tokens(Variant::Dark))));

pub fn builtin_tokens(v: Variant) -> Arc<TokenSet> { builtin::tokens(v) }

pub fn tokens() -> Arc<TokenSet> {
    #[cfg(test)]
    { ACTIVE.with(|a| a.borrow().1.clone()) }
    #[cfg(not(test))]
    { ACTIVE.read().unwrap_or_else(|e| e.into_inner()).1.clone() }
}

pub fn sp(r: SpaceRole) -> f32 { tokens().space(r) }

pub fn pad_x(r: SpaceRole) -> iced::Padding { iced::Padding::ZERO.left(sp(r)).right(sp(r)) }

pub fn pad_y(r: SpaceRole) -> iced::Padding { iced::Padding::ZERO.top(sp(r)).bottom(sp(r)) }

pub fn text_size(r: TextRole) -> f32 { tokens().text(r) }

pub fn width(r: LayoutRole) -> f32 { tokens().layout(r) }

pub fn generation() -> u64 {
    #[cfg(test)]
    { ACTIVE.with(|a| a.borrow().0) }
    #[cfg(not(test))]
    { ACTIVE.read().unwrap_or_else(|e| e.into_inner()).0 }
}

pub fn set_active(t: TokenSet) -> u64 {
    #[cfg(test)]
    {
        ACTIVE.with(|a| {
            let mut a = a.borrow_mut();
            a.0 += 1;
            a.1 = Arc::new(t);
            a.0
        })
    }
    #[cfg(not(test))]
    {
        let mut active = ACTIVE.write().unwrap_or_else(|e| e.into_inner());
        *active = (active.0 + 1, Arc::new(t));
        active.0
    }
}

pub fn for_theme(theme: &Theme) -> Arc<TokenSet> {
    let active = tokens();
    if active.palette() == theme.palette() { return active }
    builtin::tokens(if theme.extended_palette().is_dark { Variant::Dark } else { Variant::Light })
}

pub const IMAGE_COLORS: [iced::Color; 5] = [
    iced::Color::from_rgb8(0xff, 0xa6, 0x57),
    iced::Color::from_rgb8(0x79, 0xc0, 0xff),
    iced::Color::from_rgb8(0xc6, 0x9c, 0xff),
    iced::Color::from_rgb8(0x7e, 0xe7, 0x87),
    iced::Color::from_rgb8(0xff, 0x7b, 0xb0),
];

pub const MENTION: iced::Color = iced::Color::from_rgb8(0x79, 0xc0, 0xff);

pub(crate) fn syntax_color(color: iced::Color, tokens: &TokenSet) -> iced::Color {
    tokens.color(match color.into_rgba8() {
        [0x65, 0x73, 0x7e, _] => ColorRole::Text3,
        [0xbf, 0x61, 0x6a, _] => ColorRole::Term1,
        [0xa3, 0xbe, 0x8c, _] => ColorRole::Term2,
        [0xeb, 0xcb, 0x8b, _] => ColorRole::Term3,
        [0x8f, 0xa1, 0xb3, _] => ColorRole::Term4,
        [0xb4, 0x8e, 0xad, _] => ColorRole::Term5,
        [0x96, 0xb5, 0xb4, _] => ColorRole::Term6,
        [0xd0, 0x87, 0x70, _] | [0xab, 0x79, 0x67, _] => ColorRole::Warn,
        _ => ColorRole::Text,
    })
}

pub fn rgb(r: f32, g: f32, b: f32) -> iced::Color { iced::Color::from_rgb(r, g, b) }
