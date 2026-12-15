use super::tokens::{ChatSpec, IconSpec, MotionSpec, Paint, StyleKey, StyleSpec, StyleStates, TokenSet, WindowSpec};
use super::{AlphaRole, ColorRole as C, RadiusRole, StyleState, TextRole, Variant, astryx};
use super::DEFAULT_FONT as DEFAULT;
use crate::model::{Font, font::Weight};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

fn set(variant: Variant) -> TokenSet {
    let (name, colors) = match variant {
        Variant::Dark => ("Astryx Neutral Dark", astryx::DARK),
        Variant::Light => ("Astryx Neutral Light", astryx::LIGHT),
    };
    TokenSet {
        name: name.into(),
        variant,
        colors,
        text: std::array::from_fn(|i| {
            let font = match TextRole::ALL[i] {
                TextRole::Title => Font { weight: Weight::Semibold, ..DEFAULT },
                TextRole::Heading => Font { weight: Weight::Bold, ..DEFAULT },
                TextRole::Label => Font { weight: Weight::Medium, ..DEFAULT },
                TextRole::Mono => Font::MONOSPACE,
                TextRole::Body | TextRole::Caption => DEFAULT,
            };
            (astryx::TEXT[i], font)
        }),
        space: astryx::SPACE,
        radii: astryx::RADII,
        alphas: [0.55, 0.4, 0.35, 0.9],
        layout: [700.0, 272.0, 380.0, 520.0, 760.0, 160.0, 190.0, 1440.0, 900.0, 900.0, 640.0, 660.0, 640.0, 560.0, 780.0, 360.0, 280.0, 52.0, 6.0, 128.0, 80.0, 48.0, 32.0],
        styles: styles(),
        line_height: astryx::LINE_HEIGHT,
        lines: [1.6, 1.25, 1.0],
        text_scale: 1.0,
        space_scale: 1.0,
        explicit_colors: 0,
        fonts: Vec::new(),
        ground: None,
        window: WindowSpec::default(),
        icon: IconSpec::default(),
        motion: MotionSpec::default(),
        chat: ChatSpec::default(),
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
    use Paint::{Alpha, Role, Scaled};
    use RadiusRole::{Card, Chip, Composer, Dot, Pill, Row};
    use StyleState::{Base, Disabled, Focused, Hover, Pressed, Selected};
    let filled = |bg: C, fg: C, r| {
        states(&[
            (Base, spec(Some(Role(bg)), Some(fg), None, Some(r))),
            (Hover, spec(Some(Alpha(bg, AlphaRole::Hover)), None, None, None)),
            (Pressed, spec(Some(Scaled(bg, 0.8)), None, None, None)),
            (Disabled, spec(Some(Role(C::Hover)), Some(C::DisabledText), None, None)),
        ])
    };
    let plain = |bg: Option<C>, fg: Option<C>, border: Option<Paint>, r| states(&[(Base, spec(bg.map(Role), fg, border, r))]);
    let only_bg = |bg: Paint, r| states(&[(Base, spec(Some(bg), None, None, Some(r)))]);
    let border = |role: C| spec(None, None, Some(Role(role)), None);
    let hover = spec(Some(Role(C::Hover)), Some(C::Text), None, None);
    let selected = spec(Some(Role(C::Selected)), Some(C::Text), None, None);
    let pressed = spec(Some(Role(C::Pressed)), Some(C::Text), None, None);
    let disabled = spec(None, Some(C::DisabledText), None, None);
    let mut new_session = filled(C::Text, C::Side, Row);
    new_session[Focused as usize] = border(C::Focus);
    let field = states(&[
        (Base, spec(Some(Role(C::Ground)), Some(C::Text), Some(Role(C::ControlBorder)), Some(Row))),
        (Hover, border(C::Text3)),
        (Focused, border(C::Focus)),
        (Disabled, spec(Some(Role(C::Raised)), Some(C::DisabledText), Some(Role(C::Line)), None)),
    ]);
    let mut popup = plain(Some(C::Card), Some(C::Text), Some(Role(C::LineStrong)), Some(Card));
    if let Some(base) = &mut popup[Base as usize] {
        base.shadow = Some(Role(C::Shadow));
        base.shadow_y = Some(4.0);
        base.shadow_blur = Some(12.0);
    }
    [
        ("button", "primary", filled(C::Accent, C::OnAccent, Row)),
        ("button", "accent", filled(C::Accent, C::OnAccent, Row)),
        ("button", "danger", filled(C::DangerFill, C::OnDangerFill, Row)),
        ("button", "secondary", states(&[(Base, spec(None, Some(C::Text), Some(Role(C::ControlBorder)), Some(Row))), (Hover, hover), (Pressed, pressed), (Disabled, disabled)])),
        ("button", "ghost", states(&[(Base, spec(None, Some(C::Text2), None, Some(Row))), (Hover, hover), (Disabled, disabled)])),
        ("button", "row", states(&[(Base, spec(None, Some(C::Text), None, Some(Row))), (Hover, hover), (Pressed, pressed), (Selected, selected), (Disabled, disabled)])),
        ("button", "activity", states(&[])),
        ("button", "tab", states(&[(Base, spec(None, Some(C::Text2), None, Some(Row))), (Hover, hover), (Selected, selected), (Disabled, disabled)])),
        ("button", "flat", states(&[(Base, spec(None, Some(C::Text), None, Some(Chip))), (Disabled, disabled)])),
        ("button", "new_session", new_session),
        ("tile", "tab", states(&[])),
        ("sidebar", "list", states(&[])),
        ("container", "ground", plain(Some(C::Ground), Some(C::Text), None, None)),
        ("container", "side", plain(Some(C::Side), Some(C::Text), None, None)),
        ("container", "activity", states(&[])),
        ("container", "card", plain(Some(C::Card), Some(C::Text), Some(Role(C::Line)), Some(Card))),
        ("container", "attention", plain(Some(C::Card), Some(C::Text), Some(Role(C::Focus)), Some(Card))),
        ("container", "raised", plain(Some(C::Raised), Some(C::Text), Some(Role(C::Line)), Some(Card))),
        ("container", "composer", plain(Some(C::Card), Some(C::Text), Some(Role(C::ControlBorder)), Some(Composer))),
        ("container", "warning", plain(Some(C::WarnFill), Some(C::OnWarnFill), None, Some(Row))),
        ("container", "popup", popup),
        ("container", "tooltip", plain(Some(C::Raised), Some(C::Text), Some(Role(C::LineStrong)), Some(Chip))),
        ("container", "well", plain(Some(C::Ground), Some(C::Text), Some(Role(C::LineStrong)), Some(Chip))),
        ("container", "error", plain(Some(C::DangerFill), Some(C::OnDangerFill), None, Some(Row))),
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
                (Base, spec(None, Some(C::OnAccent), Some(Role(C::ControlBorder)), Some(Chip))),
                (Hover, border(C::Focus)),
                (Selected, spec(Some(Role(C::Accent)), None, Some(Role(C::Accent)), None)),
            ]),
        ),
        ("slider", "rail", plain(Some(C::LineStrong), Some(C::Accent), None, None)),
        ("slider", "handle", states(&[(Base, spec(Some(Role(C::EffortHandle)), None, None, None)), (Hover, border(C::Focus))])),
        ("progress", "track", only_bg(Role(C::LineStrong), Pill)),
        ("progress", "fill", only_bg(Role(C::Text2), Pill)),
        ("scrollbar", "scroller", states(&[(Base, spec(Some(Role(C::ControlBorder)), None, None, Some(Pill))), (Hover, spec(Some(Role(C::Text3)), None, None, None))])),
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
