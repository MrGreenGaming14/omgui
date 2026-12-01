use super::*;
use crate::kit::style::{self, ButtonKind};
use iced::{Color, Font};
use iced::widget::button;
use omgui_settings::app::ThemeRef;
use std::fs;
use std::path::Path;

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
#[test]
fn fonts_scales_and_line_height_apply() {
    let overrides = r##"
        font.ui = "Inter"
        font.title = "Georgia"
        scale.text = 1.5
        space.m = 10
        scale.space = 2
        line.height = 1.6
    "##;
    let (t, errors) = resolve(&appearance("dark", overrides), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(t.text(TextRole::Body), 21.0);
    assert_eq!(t.text_base(TextRole::Body), 14.0);
    assert_eq!(t.font(TextRole::Body).family, iced::font::Family::Name("Inter"));
    assert_eq!(t.font(TextRole::Title).family, iced::font::Family::Name("Georgia"));
    assert_eq!(t.font(TextRole::Mono), Font::MONOSPACE);
    assert_eq!(t.space(SpaceRole::M), 20.0);
    assert_eq!(t.space_base(SpaceRole::M), 10.0);
    set_active(t);
    assert_eq!(tokens().line_height, 1.6);
}

#[test]
fn scale_out_of_range_errors_and_leaves_sizes() {
    let (t, errors) = resolve(&appearance("dark", r#"scale.text = 9"#), Variant::Dark);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(t.text(TextRole::Body), 14.0);
    assert_eq!(t.text_scale, 1.0);
}

fn write_theme(dir: &Path, id: &str, body: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join(format!("{id}.toml")), body).unwrap();
}

#[test]
fn user_theme_resolves_and_profile_override_wins() {
    let dir = tempfile::tempdir().unwrap();
    write_theme(dir.path(), "solarized", "name = \"Solarized\"\nbase = \"light\"\ncolor.accent = \"#ff0000\"\n");
    let notices = scan_themes(dir.path());
    assert!(notices.is_empty(), "{notices:?}");
    assert!(is_user_theme("solarized"));
    assert!(theme_choices().iter().any(|(id, name)| id == "solarized" && name == "Solarized"));
    let (t, errors) = resolve(&appearance("solarized", ""), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(t.variant, Variant::Light);
    assert_eq!(t.color(ColorRole::Accent), Color::from_rgb8(255, 0, 0));
    let (t, errors) = resolve(&appearance("solarized", r##"color.accent = "#00ff00""##), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(t.color(ColorRole::Accent), Color::from_rgb8(0, 255, 0));
}

#[test]
fn scan_notices_bad_stem() {
    let dir = tempfile::tempdir().unwrap();
    write_theme(dir.path(), "My Theme", "base = \"dark\"\n");
    write_theme(dir.path(), "ok", "base = \"dark\"\n");
    let notices = scan_themes(dir.path());
    assert!(notices.iter().any(|n| n.contains("My Theme")), "{notices:?}");
    assert!(is_user_theme("ok"));
    assert!(!is_user_theme("my-theme"));
}

#[test]
fn save_as_theme_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let overrides = r##"
        color.accent = "#123456"
        radius.card = 20
        alpha.disabled = 0.2
        style.button.primary.base.bg = "ok"
        text.body = 15
        scale.text = 1.25
        line.height = 1.4
    "##;
    let before = appearance("dark", overrides);
    let (set_before, _) = resolve(&before, Variant::Dark);
    let (slug, after) = save_as_theme(dir.path(), "My Cool Theme", &before, Variant::Dark).unwrap();
    assert_eq!(slug, "my-cool-theme");
    assert_eq!(after.theme.as_str(), "my-cool-theme");
    for kind in ["color", "radius", "alpha", "style"] {
        assert!(!after.overrides.contains_key(kind), "{kind} still present: {:?}", after.overrides);
    }
    for kind in ["text", "scale", "line"] {
        assert!(after.overrides.contains_key(kind), "{kind} missing: {:?}", after.overrides);
    }
    let (set_after, problems) = resolve(&after, Variant::Dark);
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(set_after, set_before);
    // Saving from a user theme copies the theme's own table and overlays the moved
    // overrides, so the new theme resolves identically to the source appearance.
    let dir2 = tempfile::tempdir().unwrap();
    write_theme(dir2.path(), "solarized", "name = \"Solarized\"\nbase = \"light\"\ncolor.accent = \"#ff0000\"\ncolor.hover = \"#00ff00\"\nradius.card = 12\n");
    assert!(scan_themes(dir2.path()).is_empty());
    let user = appearance("solarized", r##"
        color.accent = "#123456"
        style.button.primary.base.bg = "ok"
    "##);
    let (set_user, _) = resolve(&user, Variant::Light);
    let (slug2, after2) = save_as_theme(dir2.path(), "User Save", &user, Variant::Light).unwrap();
    assert_eq!(slug2, "user-save");
    assert_eq!(after2.theme.as_str(), "user-save");
    assert!(after2.overrides.is_empty(), "{:?}", after2.overrides);
    let saved: toml::Table = toml::from_str(&fs::read_to_string(dir2.path().join("user-save.toml")).unwrap()).unwrap();
    assert_eq!(saved.get("color.accent"), Some(&toml::Value::String("#123456".into())), "override wins over the source theme's key");
    assert_eq!(saved.get("color.hover"), Some(&toml::Value::String("#00ff00".into())), "source theme's untouched key survives");
    assert_eq!(saved.get("radius.card"), Some(&toml::Value::Integer(12)), "source theme's untouched key survives");
    let (set_user_after, problems2) = resolve(&after2, Variant::Light);
    assert!(problems2.is_empty(), "{problems2:?}");
    assert_eq!(set_user_after, set_user);
}

#[test]
fn save_as_theme_slug_clash_appends_number() {
    let dir = tempfile::tempdir().unwrap();
    let a = appearance("dark", r##"color.accent = "#ff0000""##);
    let (first, _) = save_as_theme(dir.path(), "Cool Theme", &a, Variant::Dark).unwrap();
    assert_eq!(first, "cool-theme");
    let (second, _) = save_as_theme(dir.path(), "Cool Theme", &a, Variant::Dark).unwrap();
    assert_eq!(second, "cool-theme-2");
    let (third, _) = save_as_theme(dir.path(), "Cool Theme", &a, Variant::Dark).unwrap();
    assert_eq!(third, "cool-theme-3");
    let (builtin_clash, _) = save_as_theme(dir.path(), "Dark", &a, Variant::Dark).unwrap();
    assert_eq!(builtin_clash, "dark-2");
}
