mod astryx;
mod builtin;
pub mod contrast;
pub mod inspector;
mod recipe;
#[cfg(test)]
mod recipe_tests;
#[cfg(test)]
mod tests;
mod tokens;
mod user;

pub use recipe::{Corners, Interaction, Rail};
pub use tokens::{Backdrop, ChromePaint, GroundAlign, GroundAttach, GroundFit, GroundGradient, GroundPattern, GroundSpec, IconSpec, Look, MotionSpec, Paint, PatternKind, StyleKey, StyleSpec, StyleStates, TokenSet, TokenValue, WindowSpec, family, font_name, hex_string, override_value, set_override};
pub use user::{SIZING_KINDS, UserTheme, delete_theme, export_theme, save_as_theme, scan_themes, theme_chain, theme_children, theme_choices, theme_font_files, theme_value, themes_stamp, user_themes};

use iced::Theme;
use omgui_settings::app::Appearance;
use omgui_util::error::{Errc, Error};
use std::path::PathBuf;
use std::sync::Arc;
#[cfg(not(any(test, feature = "testing")))]
use std::sync::{LazyLock, RwLock};
#[cfg(any(test, feature = "testing"))]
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
        Mention = "mention", Chip1 = "chip.1", Chip2 = "chip.2", Chip3 = "chip.3", Chip4 = "chip.4", Chip5 = "chip.5",
        EffortHandle = "effort.handle",
        SyntaxComment = "syntax.comment", SyntaxVariable = "syntax.variable", SyntaxString = "syntax.string",
        SyntaxType = "syntax.type", SyntaxFunction = "syntax.function", SyntaxKeyword = "syntax.keyword",
        SyntaxSupport = "syntax.support", SyntaxNumber = "syntax.number", SyntaxConstant = "syntax.constant",
        ShimmerBase = "shimmer.base", ShimmerPeak = "shimmer.peak", ShimmerMid = "shimmer.mid", Loader = "loader", Done = "done",
        Focus = "focus", Info = "info", ControlBorder = "line.control", Pressed = "pressed",
        DangerFill = "danger.fill", OnDangerFill = "on.danger.fill", WarnFill = "warn.fill",
        OnWarnFill = "on.warn.fill", DisabledText = "text.disabled",
    }
    TextRole { Title = "title", Heading = "heading", Body = "body", Label = "label", Caption = "caption", Mono = "mono" }
    LineRole { Prose = "prose", Terminal = "terminal", Code = "code" }
    SpaceRole { Xs = "xs", S = "s", M = "m", L = "l", Xl = "xl", Gutter = "gutter" }
    RadiusRole { Pill = "pill", Chip = "chip", Row = "row", Card = "card", Dot = "dot", Composer = "composer" }
    AlphaRole { Muted = "muted", Disabled = "disabled", Tint = "tint", Hover = "hover" }
    LayoutRole {
        ComposerWidth = "composer.width", NavWidth = "nav.width", ListWidth = "list.width",
        PopupWidth = "popup.width", ContentWidth = "content.width", LabelColumn = "label.column",
        ComposerInset = "composer.inset", MainWidth = "main.width", MainHeight = "main.height",
        WindowWidth = "window.width", WindowHeight = "window.height", DialogWidth = "dialog.width",
        DetachWidth = "detach.width", DetachHeight = "detach.height", TallHeight = "tall.height",
        MinWidth = "min.width", MinHeight = "min.height", BarHeight = "bar.height", ScrollbarWidth = "scrollbar.width",
        TodosHeight = "todos.height",
        ActivityWidth = "activity.width", ActivityIconWidth = "activity.icon.width",
        TileBarHeight = "tile.bar.height",
    }
}

omgui_util::str_enum! {
    pub Variant { Light => "light", Dark => "dark" }
}

omgui_util::str_enum! {
    pub StyleState {
        Base => "base", Hover => "hover", Pressed => "pressed", Selected => "selected",
        Disabled => "disabled", Focused => "focused", SelectedHover => "selected_hover"
    }
}

const _: () = assert!(ColorRole::COUNT <= u128::BITS as usize, "explicit colour bits live in a u128");

impl ColorRole {
    pub fn term(n: usize) -> Self { Self::ALL[Self::Term0 as usize + n.min(15)] }

    /// The `n`th (1-based, cycling) image-chip colour in the composer.
    pub fn chip(n: u32) -> Self { Self::ALL[Self::Chip1 as usize + (n.saturating_sub(1) as usize % 5)] }

    /// Custom syntax follows a related terminal or text role when a user sets it.
    /// Otherwise the built-in Neutral syntax token remains in effect.
    fn syntax_source(self) -> Option<Self> {
        Some(match self {
            Self::SyntaxComment => Self::Text3,
            Self::SyntaxVariable => Self::Term1,
            Self::SyntaxString => Self::Term2,
            Self::SyntaxType => Self::Term3,
            Self::SyntaxFunction => Self::Term4,
            Self::SyntaxKeyword => Self::Term5,
            Self::SyntaxSupport => Self::Term6,
            Self::SyntaxNumber | Self::SyntaxConstant => Self::Warn,
            _ => return None,
        })
    }

    /// The shimmer, spinner and done mark follow semantic roles unless explicitly set.
    pub fn fallback(self) -> Option<Paint> {
        Some(match self {
            Self::ShimmerBase => Paint::Role(Self::Text2),
            Self::ShimmerPeak => Paint::Role(Self::Accent),
            Self::ShimmerMid => Paint::Alpha(Self::ShimmerPeak, AlphaRole::Muted),
            Self::Loader => Paint::Role(Self::Accent),
            Self::Done => Paint::Role(Self::Ok),
            _ => return None,
        })
    }
}

pub const THEMES: &[(&str, &str, &[Variant])] = &[("dark", "Dark", &[Variant::Dark]), ("light", "Light", &[Variant::Light]), ("system", "System", &[Variant::Dark, Variant::Light])];

pub fn resolve(a: &Appearance, preferred: Variant) -> (TokenSet, Vec<Error>) {
    let mut errors = Vec::new();
    let id = a.theme.as_str();
    let mut set = if let Some(theme) = user::user_theme(id) {
        let chain = user::theme_chain(id);
        let mut base = (*builtin::tokens(theme.base)).clone();
        let mut fonts: Vec<PathBuf> = Vec::new();
        for t in &chain {
            fonts.extend(t.fonts.iter().cloned());
        }
        fonts.sort_unstable();
        fonts.dedup();
        base.fonts = fonts;
        // Chain layers apply root first, active theme last, so a child's keys win over its parents';
        // each layer resolves its image/icon paths against its own folder.
        for t in &chain {
            errors.extend(base.apply_table_in(&t.table, t.folder.as_deref()));
        }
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
    errors.extend(set.apply_table_in(&a.overrides, None));
    (set, errors)
}

#[cfg(any(test, feature = "testing"))]
thread_local! {
    static ACTIVE: RefCell<(u64, Arc<TokenSet>)> = RefCell::new((0, builtin::tokens(Variant::Dark)));
}

#[cfg(not(any(test, feature = "testing")))]
static ACTIVE: LazyLock<RwLock<(u64, Arc<TokenSet>)>> = LazyLock::new(|| RwLock::new((0, builtin::tokens(Variant::Dark))));

pub fn builtin_tokens(v: Variant) -> Arc<TokenSet> { builtin::tokens(v) }

pub fn tokens() -> Arc<TokenSet> {
    #[cfg(any(test, feature = "testing"))]
    { ACTIVE.with(|a| a.borrow().1.clone()) }
    #[cfg(not(any(test, feature = "testing")))]
    { ACTIVE.read().unwrap_or_else(|e| e.into_inner()).1.clone() }
}

pub fn sp(r: SpaceRole) -> f32 { tokens().space(r) }

pub fn pad_x(r: SpaceRole) -> iced::Padding { iced::Padding::ZERO.left(sp(r)).right(sp(r)) }

pub fn pad_y(r: SpaceRole) -> iced::Padding { iced::Padding::ZERO.top(sp(r)).bottom(sp(r)) }

pub fn text_size(r: TextRole) -> f32 { tokens().text(r) }

pub fn width(r: LayoutRole) -> f32 { tokens().layout(r) }

/// Relative line height for prose, terminal or code text.
pub fn line(r: LineRole) -> f32 { tokens().line(r) }

pub fn generation() -> u64 {
    #[cfg(any(test, feature = "testing"))]
    { ACTIVE.with(|a| a.borrow().0) }
    #[cfg(not(any(test, feature = "testing")))]
    { ACTIVE.read().unwrap_or_else(|e| e.into_inner()).0 }
}

pub fn set_active(t: TokenSet) -> u64 {
    #[cfg(any(test, feature = "testing"))]
    {
        ACTIVE.with(|a| {
            let mut a = a.borrow_mut();
            a.0 += 1;
            a.1 = Arc::new(t);
            a.0
        })
    }
    #[cfg(not(any(test, feature = "testing")))]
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

/// Maps the highlighter's base16-ocean colours onto the theme's `syntax.*` roles.
pub fn syntax_color(color: iced::Color, tokens: &TokenSet) -> iced::Color {
    tokens.color(match color.into_rgba8() {
        [0x65, 0x73, 0x7e, _] => ColorRole::SyntaxComment,
        [0xbf, 0x61, 0x6a, _] => ColorRole::SyntaxVariable,
        [0xa3, 0xbe, 0x8c, _] => ColorRole::SyntaxString,
        [0xeb, 0xcb, 0x8b, _] => ColorRole::SyntaxType,
        [0x8f, 0xa1, 0xb3, _] => ColorRole::SyntaxFunction,
        [0xb4, 0x8e, 0xad, _] => ColorRole::SyntaxKeyword,
        [0x96, 0xb5, 0xb4, _] => ColorRole::SyntaxSupport,
        [0xd0, 0x87, 0x70, _] => ColorRole::SyntaxNumber,
        [0xab, 0x79, 0x67, _] => ColorRole::SyntaxConstant,
        _ => ColorRole::Text,
    })
}

/// Font families the active token set names that the font system doesn't have.
/// Empty while fonts are still loading, so a theme's own fonts are never reported early.
pub fn missing_fonts(set: &TokenSet) -> Vec<Error> {
    if crate::fonts::loading() { return Vec::new() }
    let known = crate::fonts::families();
    let mut missing: Vec<&str> = Vec::new();
    for name in set.text.iter().filter_map(|(_, font)| font_name(*font)) {
        if !known.iter().any(|k| k.eq_ignore_ascii_case(name)) && !missing.iter().any(|k| k.eq_ignore_ascii_case(name)) {
            missing.push(name);
        }
    }
    missing.sort_unstable();
    missing.into_iter().map(|name| Error::new(Errc::NotFound, format!("font `{name}` is not installed; the default font is used instead"))).collect()
}

pub fn rgb(r: f32, g: f32, b: f32) -> iced::Color { iced::Color::from_rgb(r, g, b) }
