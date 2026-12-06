use super::tokens::{IconSpec, MotionSpec, Paint, StyleKey, StyleSpec, StyleStates, TokenSet, WindowSpec};
use super::{AlphaRole, ColorRole as C, RadiusRole, StyleState, Variant};
use iced::{Color, Font, color};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

const DARK: [Color; C::COUNT] = [
    color!(0x262624), color!(0x1f1e1d), color!(0x2b2a28), color!(0x30302e), color!(0x2b2a28), color!(0x34332f),
    color!(0x33322f), color!(0x4a4945), color!(0xecebe6), color!(0xb7b5ac), color!(0x9a988f), color!(0x7fb7a4),
    color!(0x1f1e1d), color!(0x6fbf73), color!(0xf0b866), color!(0xe8a0a0), color!(0x6fbf73, 0.14), color!(0xe8a0a0, 0.14),
    color!(0x7fb7a4), Color { r: 0.055, g: 0.051, b: 0.047, a: 0.6 }, Color { r: 0.0, g: 0.0, b: 0.0, a: 0.45 },
    color!(0x3a3a37), color!(0xe8a0a0), color!(0x6fbf73), color!(0xf0b866), color!(0x6fa0bf), color!(0xaca0b0),
    color!(0x6fb099), color!(0xbabab6), color!(0x7f7f7b), color!(0xe9b6b5), color!(0x94cc95), color!(0xefc78c),
    color!(0x94b7cb), color!(0xbfb7c0), color!(0x94c1b0), color!(0xecebe6),
    // mention, chip.1..chip.5
    color!(0x79c0ff), color!(0xffa657), color!(0x79c0ff), color!(0xc69cff), color!(0x7ee787), color!(0xff7bb0), color!(0xffffff),
    // syntax.*: placeholders (copies of what they follow until a theme sets them)
    color!(0x9a988f), color!(0xe8a0a0), color!(0x6fbf73), color!(0xf0b866), color!(0x6fa0bf), color!(0xaca0b0), color!(0x6fb099), color!(0xf0b866), color!(0xf0b866),
    color!(0x9a988f), color!(0x7fb7a4), color!(0x7fb7a4), color!(0x7fb7a4), color!(0x6fbf73),
];

const LIGHT: [Color; C::COUNT] = [
    color!(0xfaf9f5), color!(0xf1efe8), color!(0xffffff), color!(0xffffff), color!(0xebe8df), color!(0xe4e0d5),
    color!(0xe3e0d6), color!(0xcbc7bb), color!(0x1f1e1d), color!(0x55534d), color!(0x6f6d66), color!(0x2f7a66),
    color!(0xffffff), color!(0x2f8f5b), color!(0x8a560c), color!(0xb3423a), color!(0x2f8f5b, 0.12), color!(0xb3423a, 0.12),
    color!(0x2f7a66), Color { r: 0.1, g: 0.1, b: 0.09, a: 0.35 }, Color { r: 0.0, g: 0.0, b: 0.0, a: 0.18 },
    color!(0x353433), color!(0xb3423a), color!(0x2f8f5b), color!(0x8a560c), color!(0x2f438f), color!(0x714364),
    color!(0x2f6975), color!(0xc3c2bf), color!(0x82817e), color!(0xc87972), color!(0x6caf89), color!(0xac8752),
    color!(0x6c7aae), color!(0x9a7990), color!(0x6c949b), color!(0xfaf9f5),
    // mention, chip.1..chip.5
    color!(0x79c0ff), color!(0xffa657), color!(0x79c0ff), color!(0xc69cff), color!(0x7ee787), color!(0xff7bb0), color!(0xffffff),
    // syntax.*: placeholders (copies of what they follow until a theme sets them)
    color!(0x6f6d66), color!(0xb3423a), color!(0x2f8f5b), color!(0x8a560c), color!(0x2f438f), color!(0x714364), color!(0x2f6975), color!(0x8a560c), color!(0x8a560c),
    color!(0x6f6d66), color!(0x2f7a66), color!(0x2f7a66), color!(0x2f7a66), color!(0x2f8f5b),
];

fn set(variant: Variant) -> TokenSet {
    let (name, colors) = match variant { Variant::Dark => ("Oh My GUI Dark", DARK), Variant::Light => ("Oh My GUI Light", LIGHT) };
    TokenSet {
        name: name.into(),
        variant,
        colors,
        text: [20.0, 16.0, 14.0, 13.0, 12.0, 12.0].map(|s| (s, Font::DEFAULT)),
        space: [4.0, 8.0, 12.0, 16.0, 24.0, 24.0],
        radii: [4.0, 6.0, 8.0, 12.0, 99.0],
        alphas: [0.55, 0.4, 0.35, 0.9],
        layout: [700.0, 272.0, 380.0, 520.0, 760.0, 160.0, 190.0, 1440.0, 900.0, 900.0, 640.0, 660.0, 640.0, 560.0, 780.0, 360.0, 280.0, 52.0, 6.0, 128.0],
        styles: styles(),
        line_height: 1.3,
        lines: [1.6, 1.25, 1.0],
        text_scale: 1.0,
        space_scale: 1.0,
        explicit_colors: 0,
        fonts: Vec::new(),
        ground: None,
        window: WindowSpec::default(),
        icon: IconSpec::default(),
        motion: MotionSpec::default(),
    }
    .with_mono()
}

impl TokenSet {
    fn with_mono(mut self) -> Self {
        self.text[super::TextRole::Mono as usize].1 = Font::MONOSPACE;
        self
    }
}

fn spec(bg: Option<Paint>, fg: Option<C>, border: Option<Paint>, radius: Option<RadiusRole>) -> Option<StyleSpec> {
    Some(StyleSpec { bg, fg: fg.map(Paint::Role), border, radius, ..StyleSpec::default() })
}

/// A state array with `entries` set and every other state empty.
fn states(entries: &[(StyleState, Option<StyleSpec>)]) -> [Option<StyleSpec>; StyleState::COUNT] {
    let mut s = [None; StyleState::COUNT];
    for (state, spec) in entries {
        s[*state as usize] = *spec;
    }
    s
}

fn styles() -> HashMap<StyleKey, StyleStates> {
    use Paint::{Alpha, Role};
    use RadiusRole::{Card, Chip, Dot, Pill, Row};
    use StyleState::{Base, Disabled, Focused, Hover, Pressed, Selected};
    let filled = |bg: C, fg: C, r| {
        states(&[
            (Base, spec(Some(Role(bg)), Some(fg), None, Some(r))),
            (Hover, spec(Some(Alpha(bg, AlphaRole::Hover)), None, None, None)),
            (Disabled, spec(Some(Alpha(bg, AlphaRole::Disabled)), None, None, None)),
        ])
    };
    let plain = |bg: Option<C>, fg: Option<C>, border: Option<Paint>, r| states(&[(Base, spec(bg.map(Role), fg, border, r))]);
    let only_bg = |bg: Paint, r| states(&[(Base, spec(Some(bg), None, None, Some(r)))]);
    let border = |role: C| spec(None, None, Some(Role(role)), None);
    let hover = spec(Some(Role(C::Hover)), Some(C::Text), None, None);
    let selected = spec(Some(Role(C::Selected)), Some(C::Text), None, None);
    let disabled_text = spec(None, Some(C::Text3), None, None);
    let field = states(&[(Base, spec(Some(Role(C::Side)), Some(C::Text), Some(Role(C::Line)), Some(Chip))), (Hover, border(C::LineStrong)), (Focused, border(C::Accent))]);
    let mut popup = plain(Some(C::Card), Some(C::Text), Some(Role(C::LineStrong)), Some(Card));
    if let Some(base) = &mut popup[Base as usize] {
        base.shadow = Some(Role(C::Shadow));
        base.shadow_y = Some(16.0);
        base.shadow_blur = Some(40.0);
    }
    [
        ("button", "primary", filled(C::Text, C::Side, Row)),
        ("button", "accent", filled(C::Accent, C::OnAccent, Row)),
        ("button", "danger", filled(C::Danger, C::OnAccent, Row)),
        ("button", "secondary", states(&[(Base, spec(None, Some(C::Text), Some(Role(C::LineStrong)), Some(Row))), (Hover, hover), (Disabled, disabled_text)])),
        ("button", "ghost", states(&[(Base, spec(None, Some(C::Text2), None, Some(Chip))), (Hover, hover), (Disabled, disabled_text)])),
        ("button", "row", states(&[(Base, spec(None, Some(C::Text), None, Some(Row))), (Hover, hover), (Pressed, selected), (Selected, selected), (Disabled, disabled_text)])),
        ("button", "tab", states(&[(Base, spec(None, Some(C::Text2), None, Some(Row))), (Hover, hover), (Selected, selected), (Disabled, disabled_text)])),
        ("button", "flat", states(&[(Base, spec(None, Some(C::Text), None, Some(Chip))), (Disabled, disabled_text)])),
        ("button", "new_session", states(&[])),
        ("tile", "tab", states(&[])),
        ("sidebar", "list", states(&[])),
        ("container", "ground", plain(Some(C::Ground), Some(C::Text), None, None)),
        ("container", "side", plain(Some(C::Side), Some(C::Text), None, None)),
        ("container", "card", plain(Some(C::Card), Some(C::Text), Some(Role(C::Line)), Some(Card))),
        ("container", "attention", plain(Some(C::Card), Some(C::Text), Some(Alpha(C::Warn, AlphaRole::Tint)), Some(Card))),
        ("container", "raised", plain(Some(C::Raised), Some(C::Text), Some(Role(C::Line)), Some(Card))),
        ("container", "popup", popup),
        ("container", "tooltip", plain(Some(C::Raised), Some(C::Text), Some(Role(C::LineStrong)), Some(Chip))),
        ("container", "well", plain(Some(C::Ground), Some(C::Text), Some(Role(C::LineStrong)), Some(Chip))),
        ("container", "error", states(&[(Base, spec(Some(Alpha(C::Danger, AlphaRole::Tint)), Some(C::Text), Some(Role(C::Danger)), Some(Chip)))])),
        ("container", "badge", plain(None, Some(C::Text3), None, None)),
        ("container", "scrim", plain(Some(C::Scrim), None, None, None)),
        ("input", "field", field),
        ("input", "bare", states(&[])),
        ("pick", "field", field),
        ("editor", "field", states(&[])),
        ("editor", "bare", states(&[])),
        (
            "check",
            "box",
            states(&[
                (Base, spec(None, Some(C::OnAccent), Some(Role(C::LineStrong)), Some(Chip))),
                (Hover, border(C::Text3)),
                (Selected, spec(Some(Role(C::Accent)), None, Some(Role(C::Accent)), None)),
            ]),
        ),
        ("slider", "rail", states(&[])),
        ("slider", "handle", states(&[])),
        ("progress", "track", states(&[])),
        ("progress", "fill", states(&[])),
        ("scrollbar", "scroller", states(&[(Base, spec(Some(Role(C::LineStrong)), None, None, Some(Pill))), (Hover, spec(Some(Role(C::Text3)), None, None, None))])),
        ("scrollbar", "rail", states(&[])),
        ("meter", "track", only_bg(Role(C::LineStrong), Dot)),
        ("meter", "fill", only_bg(Role(C::Accent), Dot)),
        ("meter", "warn", only_bg(Role(C::Warn), Dot)),
        ("meter", "danger", only_bg(Role(C::Danger), Dot)),
    ]
    .into_iter()
    .map(|(component, part, states)| (StyleKey { component, part }, StyleStates(states)))
    .collect()
}

static SETS: LazyLock<[Arc<TokenSet>; 2]> = LazyLock::new(|| [Arc::new(set(Variant::Light)), Arc::new(set(Variant::Dark))]);

pub(super) fn tokens(v: Variant) -> Arc<TokenSet> { SETS[v as usize].clone() }
