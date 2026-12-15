pub mod api;
mod astryx;
mod builtin;
pub mod contrast;
pub mod inspector;
pub mod model;
mod recipe;
mod tokens;
mod user;
pub mod ground;
pub mod wire;
mod icon_names;

pub use recipe::{Corners, Interaction, Rail};
pub use tokens::{Backdrop, ChatSpec, ChromePaint, GroundAlign, GroundAttach, GroundFit, GroundGradient, GroundPattern, GroundSpec, IconSpec, Look, MotionSpec, Paint, PatternKind, StyleKey, StyleSpec, StyleStates, ThoughtStreamMode, TokenSet, TokenValue, WindowSpec, font_name, hex_string, override_value, set_override};
pub use icon_names::ICONS;
pub use user::{MAX_THEMES, SIZING_KINDS, ThemeCatalog, UserTheme, asset_paths, delete_theme, export_theme, export_theme_named, local_metadata, local_paths, read_local, themes_stamp};

use omgui_settings::app::{Appearance, ThemeRef};
use omgui_util::error::{Errc, Error};
use std::sync::Arc;

pub const DEFAULT_FONT: model::Font = model::Font::with_name("Figtree");
pub const DEFAULT_LINE_HEIGHT: f32 = astryx::LINE_HEIGHT;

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

pub const THEMES: &[(&str, &str, &[Variant])] = &[
    ("dark", "Dark", &[Variant::Dark]),
    ("light", "Light", &[Variant::Light]),
    (ThemeRef::SYSTEM, "System", &[Variant::Dark, Variant::Light]),
    (ThemeRef::AURORA_GLASS, "Aurora Glass", &[Variant::Dark]),
];

impl ThemeCatalog {
    pub fn resolve(&self, a: &Appearance, preferred: Variant) -> (TokenSet, Vec<Error>) {
        self.resolve_traced(a, preferred, |_, _, _| {})
    }

    /// Reports successful declarations while applying each layer.
    pub fn resolve_traced(
        &self,
        a: &Appearance,
        preferred: Variant,
        mut declared: impl FnMut(&TokenSet, Option<&UserTheme>, &str),
    ) -> (TokenSet, Vec<Error>) {
        let mut errors = Vec::new();
        let id = a.theme.as_str();
        let chain = self.theme_chain(id);
        let mut set = if let Some(theme) = chain.last() {
            let mut base = (*builtin::tokens(theme.base)).clone();
            base.fonts = chain.iter().flat_map(|t| &t.fonts).cloned().collect();
            base.fonts.sort_unstable();
            base.fonts.dedup();
            // Apply parents first, resolving each layer's assets against its own folder.
            for t in chain {
                errors.extend(base.apply_table_traced(&t.table, t.folder.as_deref(), |set, key| declared(set, Some(t), key)));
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
        errors.extend(set.apply_table_traced(&a.overrides, None, |set, key| declared(set, None, key)));
        (set, errors)
    }
}

pub fn builtin_tokens(v: Variant) -> Arc<TokenSet> { builtin::tokens(v) }
