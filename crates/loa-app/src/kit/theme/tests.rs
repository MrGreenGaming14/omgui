use super::*;
use crate::kit::style::{self, ButtonKind};
use iced::Color;
use iced::widget::button;
use loa_settings::app::ThemeRef;

/// WCAG contrast ratio of two colours (1..=21).
fn contrast(a: Color, b: Color) -> f32 {
    let lum = |c: Color| {
        let ch = |v: f32| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        0.2126 * ch(c.r) + 0.7152 * ch(c.g) + 0.0722 * ch(c.b)
    };
    let (la, lb) = (lum(a), lum(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

fn appearance(theme: &str, overrides: &str) -> Appearance { Appearance { theme: ThemeRef(theme.into()), overrides: toml::from_str(overrides).unwrap() } }

#[test]
fn builtins_meet_wcag_aa_and_resolve_by_name() {
    use ColorRole::*;
    let pairs = [(Text, Ground), (Text2, Ground), (Text3, Ground), (Warn, Ground), (Text, Side), (Text2, Side), (Text3, Side), (Warn, Side), (Text, Card), (Text2, Card), (Text3, Card), (OnAccent, Accent), (Side, Text)];
    for v in Variant::ALL {
        let t = builtin_tokens(*v);
        for (fg, bg) in pairs {
            let c = contrast(t.color(fg), t.color(bg));
            assert!(c >= 4.5, "{v}: {fg} on {bg} is {c:.2}");
        }
    }
    let cases = [("light", Variant::Dark, Variant::Light, 0), ("system", Variant::Light, Variant::Light, 0), ("neon", Variant::Dark, Variant::Dark, 1)];
    for (theme, preferred, want, errors) in cases {
        let (set, problems) = resolve(&appearance(theme, ""), preferred);
        assert_eq!((set.variant, problems.len()), (want, errors), "{theme}");
    }
    assert_eq!((ColorRole::term(0), ColorRole::term(15)), (ColorRole::Term0, ColorRole::Term15));
}

#[test]
fn overrides_apply_and_report_failures() {
    let overrides = r##"
        "color.accent" = "#ff000080"
        color.line = "text.2"
        color.hover = "accent @ 0.5"
        space.m = 20
        text.body = 15.5
        style.button.ghost.hover.bg = "danger @ tint"
        style.button.ghost.base.radius = "pill"
        color.nope = "#000000"
        space.m2 = 1
        layout.nav = "wide"
        style.button.ghost.hover.bg2 = "accent"
        flag = true
    "##;
    let (t, errors) = resolve(&appearance("dark", overrides), Variant::Dark);
    assert_eq!(t.color(ColorRole::Accent), Color::from_rgba8(255, 0, 0, 128.0 / 255.0));
    assert_eq!(t.color(ColorRole::Line), t.color(ColorRole::Text2));
    assert_eq!(t.color(ColorRole::Hover), t.color(ColorRole::Accent).scale_alpha(0.5));
    assert_eq!((t.space(SpaceRole::M), t.text(TextRole::Body)), (20.0, 15.5));
    let ghost = t.look(ButtonKind::Ghost.key(), StyleState::Hover);
    assert_eq!(ghost.bg, Some(t.color(ColorRole::Danger).scale_alpha(0.35)));
    assert_eq!(ghost.border.radius, t.radius(RadiusRole::Pill).into());
    assert_eq!(errors.len(), 5, "{errors:?}");
    let theme = t.theme();
    assert!(set_active(t.clone()) > 0);
    let pressed = style::button(ButtonKind::Ghost)(&theme, button::Status::Pressed);
    assert_eq!(pressed.background, ghost.bg.map(Into::into), "pressed falls back to the hover recipe");
    let other = builtin_tokens(Variant::Light).theme();
    assert_eq!(style::Tone::Normal.color(&other), builtin_tokens(Variant::Light).color(ColorRole::Text), "a theme the active set did not build reads its builtin");
}
