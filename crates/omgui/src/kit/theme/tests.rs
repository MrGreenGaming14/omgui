use super::*;
use crate::kit::style::{self, ButtonKind};
use iced::Color;
use iced::widget::button;
use omgui_settings::app::ThemeRef;

fn appearance(theme: &str, overrides: &str) -> Appearance { Appearance { theme: ThemeRef(theme.into()), overrides: toml::from_str(overrides).unwrap() } }

#[test]
fn builtins_meet_wcag_aa_and_resolve_by_name() {
    use ColorRole::*;
    let lum = |c: Color| [c.r, c.g, c.b].map(|v| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }).iter().zip([0.2126, 0.7152, 0.0722]).map(|(v, w)| v * w).sum::<f32>();
    for v in Variant::ALL {
        let t = builtin_tokens(*v);
        for (fg, bg) in [(Text, Ground), (Text2, Ground), (Text3, Ground), (Warn, Ground), (Text3, Side), (Text3, Card), (OnAccent, Accent), (Side, Text)] {
            let (a, b) = (lum(t.color(fg)), lum(t.color(bg)));
            assert!((a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5, "{v}: {fg} on {bg}");
        }
    }
    for (theme, preferred, want, errors) in [("light", Variant::Dark, Variant::Light, 0), ("system", Variant::Light, Variant::Light, 0), ("neon", Variant::Dark, Variant::Dark, 1)] {
        let (set, problems) = resolve(&appearance(theme, ""), preferred);
        assert_eq!((set.variant, problems.len()), (want, errors), "{theme}");
    }
}

#[test]
fn overrides_apply_and_report_failures() {
    let overrides = r##"
        "color.accent" = "#ff000080"
        color.line = "text.2"
        color.hover = "accent @ 0.5"
        space.m = 20
        style.button.ghost.hover.bg = "danger @ tint"
        style.button.ghost.base.radius = "pill"
        color.nope = "#000000"
        layout.nav = "wide"
        flag = true
    "##;
    let (t, errors) = resolve(&appearance("dark", overrides), Variant::Dark);
    assert_eq!(t.color(ColorRole::Accent), Color::from_rgba8(255, 0, 0, 128.0 / 255.0));
    assert_eq!((t.color(ColorRole::Line), t.color(ColorRole::Hover), t.space(SpaceRole::M)), (t.color(ColorRole::Text2), t.color(ColorRole::Accent).scale_alpha(0.5), 20.0));
    let ghost = t.look(ButtonKind::Ghost.key(), StyleState::Hover);
    assert_eq!((ghost.bg, ghost.border.radius), (Some(t.color(ColorRole::Danger).scale_alpha(0.35)), t.radius(RadiusRole::Pill).into()));
    assert_eq!(errors.len(), 3, "{errors:?}");
    let theme = t.theme();
    set_active(t);
    let pressed = style::button(ButtonKind::Ghost)(&theme, button::Status::Pressed);
    assert_eq!(pressed.background, ghost.bg.map(Into::into), "pressed falls back to the hover recipe");
}
