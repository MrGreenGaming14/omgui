use super::*;
use crate::style::{self, ButtonKind};
use iced::{Color, Font};
use iced::widget::button;
use omgui_settings::app::ThemeRef;
use omgui_util::fs::canonicalize;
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
    let (t, errors) = resolve(&appearance("dark", "scale.text = 9\nline.height = 9"), Variant::Dark);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(t.text(TextRole::Body), 14.0);
    assert_eq!((t.text_scale, t.line_height), (1.0, 1.3));
}

fn write_theme(dir: &Path, id: &str, body: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join(format!("{id}.toml")), body).unwrap();
}

#[test]
fn user_theme_resolves_and_profile_override_wins() {
    let dir = tempfile::tempdir().unwrap();
    write_theme(dir.path(), "solarized", "name = \"Solarized\"\nbase = \"light\"\ncolor.accent = \"#ff0000\"\nlayout.todos.height = 96\n");
    let notices = scan_themes(dir.path());
    assert!(notices.is_empty(), "{notices:?}");
    assert!(user_themes().iter().any(|t| t.id == "solarized"));
    assert!(theme_choices().iter().any(|(id, name)| id == "solarized" && name == "Solarized"));
    let (t, errors) = resolve(&appearance("solarized", ""), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(t.variant, Variant::Light);
    assert_eq!(t.color(ColorRole::Accent), Color::from_rgb8(255, 0, 0));
    assert_eq!(t.layout(LayoutRole::TodosHeight), 96.0);
    let (t, errors) = resolve(&appearance("solarized", r##"color.accent = "#00ff00"
        layout.todos.height = 64.5"##), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(t.color(ColorRole::Accent), Color::from_rgb8(0, 255, 0));
    assert_eq!(t.layout(LayoutRole::TodosHeight), 64.5);
}

#[test]
fn scan_notices_bad_stem() {
    let dir = tempfile::tempdir().unwrap();
    write_theme(dir.path(), "My Theme", "base = \"dark\"\n");
    write_theme(dir.path(), "ok", "base = \"dark\"\n");
    let notices = scan_themes(dir.path());
    assert!(notices.iter().any(|n| n.contains("My Theme")), "{notices:?}");
    assert!(user_themes().iter().any(|t| t.id == "ok"));
    assert!(!user_themes().iter().any(|t| t.id == "my-theme"));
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
    let (slug, after) = save_as_theme(dir.path(), "My Cool Theme", &before, Variant::Dark, false, false).unwrap();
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
    // Saving from a user theme copies its table and overlays moved overrides, so the new theme resolves identically.
    let dir2 = tempfile::tempdir().unwrap();
    write_theme(dir2.path(), "solarized", "name = \"Solarized\"\nbase = \"light\"\ncolor.accent = \"#ff0000\"\ncolor.hover = \"#00ff00\"\nradius.card = 12\n");
    assert!(scan_themes(dir2.path()).is_empty());
    let user = appearance("solarized", r##"
        color.accent = "#123456"
        style.button.primary.base.bg = "ok"
    "##);
    let (set_user, _) = resolve(&user, Variant::Light);
    let (slug2, after2) = save_as_theme(dir2.path(), "User Save", &user, Variant::Light, false, false).unwrap();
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
    let (first, _) = save_as_theme(dir.path(), "Cool Theme", &a, Variant::Dark, false, false).unwrap();
    assert_eq!(first, "cool-theme");
    let (second, _) = save_as_theme(dir.path(), "Cool Theme", &a, Variant::Dark, false, false).unwrap();
    assert_eq!(second, "cool-theme-2");
    let (third, _) = save_as_theme(dir.path(), "Cool Theme", &a, Variant::Dark, false, false).unwrap();
    assert_eq!(third, "cool-theme-3");
    let (builtin_clash, _) = save_as_theme(dir.path(), "Dark", &a, Variant::Dark, false, false).unwrap();
    assert_eq!(builtin_clash, "dark-2");
}

fn key(component: &'static str, part: &'static str) -> StyleKey { StyleKey { component, part } }

fn border(t: &TokenSet, role: ColorRole, width: f32, radius: RadiusRole) -> iced::Border { iced::Border { color: t.color(role), width, radius: t.radius(radius).into() } }

#[test]
fn new_recipe_keys_parse_and_apply() {
    let overrides = r##"
        scale.space = 2
        style.input.field.focused.border = "danger"
        style.pick.field.hover.bg = "raised"
        style.check.box.selected.bg = "ok"
        style.slider.rail.base.fg = "warn"
        style.slider.handle.base.bg = "#ff0000"
        style.scrollbar.scroller.hover.bg = "accent"
        style.meter.track.base.bg = "line"
        style.meter.fill.base.bg = "ok"
        style.meter.warn.base.radius = "pill"
        style.meter.danger.base.bg = "danger@0.5"
        style.container.popup.base.shadow_blur = 8
        style.button.primary.base.border = "accent"
        style.button.primary.base.border_width = 2
        style.button.primary.base.shadow = "shadow"
        style.button.primary.base.shadow_x = -2
        style.button.primary.base.shadow_y = 3
        style.button.primary.base.shadow_blur = 6.5
        style.button.primary.base.padding_x = 10
        style.button.primary.base.padding_y = 4
    "##;
    let (t, errors) = resolve(&appearance("dark", overrides), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    let c = |r| t.color(r);
    assert_eq!(t.look(key("input", "field"), StyleState::Focused).border.color, c(ColorRole::Danger));
    assert_eq!(t.look(key("pick", "field"), StyleState::Hover).bg, Some(c(ColorRole::Raised)));
    assert_eq!(t.look(key("check", "box"), StyleState::Selected).bg, Some(c(ColorRole::Ok)));
    assert_eq!(t.look(key("slider", "rail"), StyleState::Base).fg, Some(c(ColorRole::Warn)));
    assert_eq!(t.look(key("slider", "handle"), StyleState::Base).bg, Some(Color::from_rgb8(255, 0, 0)));
    assert_eq!(t.look(key("scrollbar", "scroller"), StyleState::Pressed).bg, Some(c(ColorRole::Accent)), "pressed follows hover");
    assert_eq!(t.look(key("meter", "track"), StyleState::Base).bg, Some(c(ColorRole::Line)));
    assert_eq!(t.look(key("meter", "fill"), StyleState::Base).bg, Some(c(ColorRole::Ok)));
    assert_eq!(t.look(key("meter", "warn"), StyleState::Base).border.radius, t.radius(RadiusRole::Pill).into());
    assert_eq!(t.look(key("meter", "danger"), StyleState::Base).bg, Some(c(ColorRole::Danger).scale_alpha(0.5)));
    let popup = t.look(key("container", "popup"), StyleState::Base);
    assert_eq!((popup.shadow.blur_radius, popup.shadow.offset.y, popup.shadow.color), (8.0, 16.0, c(ColorRole::Shadow)));
    let primary = t.look(ButtonKind::Primary.key(), StyleState::Base);
    assert_eq!(primary.border.color, c(ColorRole::Accent));
    assert_eq!(primary.border.width, 2.0);
    assert_eq!(primary.shadow, iced::Shadow { color: c(ColorRole::Shadow), offset: iced::Vector::new(-2.0, 3.0), blur_radius: 6.5 });
    assert_eq!((primary.padding_x, primary.padding_y), (Some(20.0), Some(8.0)), "padding scales with scale.space");
    assert_eq!(primary.padding(iced::Padding::new(1.0)), iced::Padding { top: 8.0, right: 20.0, bottom: 8.0, left: 20.0 });
    let hovered = t.look(ButtonKind::Primary.key(), StyleState::Hover);
    assert_eq!((hovered.border.width, hovered.padding_x), (2.0, Some(20.0)), "states inherit new fields from base");
    let bad = r##"
        style.button.primary.base.border_width = -1
        style.button.primary.base.padding_x = "wide"
        style.button.primary.base.margin = 3
        style.nope.field.base.bg = "accent"
        style.input.field.focused.radius = "huge"
    "##;
    let (t, errors) = resolve(&appearance("dark", bad), Variant::Dark);
    assert_eq!(errors.len(), 5, "{errors:?}");
    assert_eq!(t.look(ButtonKind::Primary.key(), StyleState::Base), builtin_tokens(Variant::Dark).look(ButtonKind::Primary.key(), StyleState::Base));
}

#[test]
fn themes_without_new_keys_keep_todays_looks() {
    use ColorRole as C;
    use StyleState::*;
    let (t, errors) = resolve(&appearance("dark", r##"color.accent = "#123456""##), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    let look = |bg: Option<C>, fg: Option<C>, b: iced::Border| Look { bg: bg.map(|r| t.color(r)), fg: fg.map(|r| t.color(r)), border: b, ..Look::default() };
    let radius_only = |r: f32| iced::Border { radius: r.into(), ..iced::Border::default() };
    let chip = RadiusRole::Chip;
    let field = [
        (Base, look(Some(C::Side), Some(C::Text), border(&t, C::Line, 1.0, chip))),
        (Hover, look(Some(C::Side), Some(C::Text), border(&t, C::LineStrong, 1.0, chip))),
        (Focused, look(Some(C::Side), Some(C::Text), border(&t, C::Accent, 1.0, chip))),
        (Disabled, look(Some(C::Side), Some(C::Text), border(&t, C::Line, 1.0, chip))),
    ];
    for part in ["input", "pick"] {
        for (state, want) in field {
            assert_eq!(t.look(key(part, "field"), state), want, "{part} {state}");
        }
    }
    let cases = [
        (key("check", "box"), Base, look(None, Some(C::OnAccent), border(&t, C::LineStrong, 1.0, chip))),
        (key("check", "box"), Hover, look(None, Some(C::OnAccent), border(&t, C::Text3, 1.0, chip))),
        (key("check", "box"), Selected, look(Some(C::Accent), Some(C::OnAccent), border(&t, C::Accent, 1.0, chip))),
        (key("scrollbar", "scroller"), Base, look(Some(C::LineStrong), None, radius_only(4.0))),
        (key("scrollbar", "scroller"), Hover, look(Some(C::Text3), None, radius_only(4.0))),
        (key("scrollbar", "scroller"), Pressed, look(Some(C::Text3), None, radius_only(4.0))),
        (key("scrollbar", "rail"), Base, Look::default()),
        (key("slider", "rail"), Base, Look::default()),
        (key("progress", "track"), Base, Look::default()),
        (key("progress", "fill"), Base, Look::default()),
        (key("meter", "track"), Base, look(Some(C::LineStrong), None, radius_only(t.radius(RadiusRole::Dot)))),
        (key("meter", "fill"), Base, look(Some(C::Accent), None, radius_only(t.radius(RadiusRole::Dot)))),
        (key("meter", "warn"), Base, look(Some(C::Warn), None, radius_only(t.radius(RadiusRole::Dot)))),
        (key("meter", "danger"), Base, look(Some(C::Danger), None, radius_only(t.radius(RadiusRole::Dot)))),
    ];
    for (k, state, want) in cases {
        assert_eq!(t.look(k, state), want, "{k:?} {state}");
    }
    let handle = t.look(key("slider", "handle"), Base);
    assert_eq!(handle, Look::default(), "slider recipe defaults are empty; widgets overlay iced defaults");
    let popup = t.look(key("container", "popup"), Base);
    assert_eq!(popup.shadow, iced::Shadow { color: t.color(C::Shadow), offset: iced::Vector::new(0.0, 16.0), blur_radius: 40.0 });
    // Pre-existing recipes: no shadow (except the popup), no padding, 1px borders where a border is set.
    // Fallback recipes (`editor.field`, `editor.bare`, `input.bare`) resolve through their parent; checked separately.
    for (k, states) in &t.styles {
        if matches!(k.part, "bare") || *k == key("editor", "field") {
            continue;
        }
        for state in StyleState::ALL {
            let l = t.look(*k, *state);
            assert_eq!((l.padding_x, l.padding_y), (None, None), "{k:?} {state}");
            if *k != key("container", "popup") { assert_eq!(l.shadow, iced::Shadow::default(), "{k:?} {state}") }
            let bordered = states.0[0].and_then(|s| s.border).is_some() || states.0[*state as usize].and_then(|s| s.border).is_some();
            assert_eq!(l.border.width, if bordered { 1.0 } else { 0.0 }, "{k:?} {state}");
        }
    }
    for k in [key("editor", "field"), key("editor", "bare"), key("input", "bare")] {
        assert_eq!(t.look(k, StyleState::Base), t.look(key("input", "field"), StyleState::Base), "{k:?} falls back to the effective input recipe");
    }
    let primary_hover = t.look(ButtonKind::Primary.key(), Hover);
    assert_eq!(primary_hover, Look { bg: Some(t.color(C::Text).scale_alpha(t.alpha(AlphaRole::Hover))), ..look(None, Some(C::Side), radius_only(t.radius(RadiusRole::Row))) });
    assert_eq!(t.look(ButtonKind::Secondary.key(), Base), look(None, Some(C::Text), border(&t, C::LineStrong, 1.0, RadiusRole::Row)));
    assert_eq!(t.look(ButtonKind::Row { selected: false }.key(), Pressed), look(Some(C::Selected), Some(C::Text), radius_only(t.radius(RadiusRole::Row))));
}

#[test]
fn syntax_roles_follow_terminal_colours_until_set() {
    use ColorRole as C;
    let t = builtin_tokens(Variant::Dark);
    for (syntax, follows) in [(C::SyntaxComment, C::Text3), (C::SyntaxKeyword, C::Term5), (C::SyntaxString, C::Term2), (C::SyntaxConstant, C::Warn), (C::SyntaxNumber, C::Warn)] {
        assert_eq!(t.color(syntax), t.color(follows), "{syntax}");
    }
    assert_eq!(syntax_color(Color::from_rgb8(0xd0, 0x87, 0x70), &t), t.color(C::SyntaxNumber), "base16-ocean base09 maps to syntax.number");
    assert_eq!(syntax_color(Color::from_rgb8(0xab, 0x79, 0x67), &t), t.color(C::SyntaxConstant), "ocean constant keeps its pixel");
    let (t, errors) = resolve(&appearance("dark", r##"color."term.5" = "#010203""##), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(t.color(C::SyntaxKeyword), Color::from_rgb8(1, 2, 3), "unset syntax roles track their terminal colour");
    let (t, errors) = resolve(&appearance("dark", r##"color."term.5" = "#010203"
        color."syntax.keyword" = "#ff0000""##), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(t.color(C::SyntaxKeyword), Color::from_rgb8(255, 0, 0));
    assert_eq!(t.color(C::SyntaxString), t.color(C::Term2), "other syntax roles still follow");
    assert_eq!(t.color(C::SyntaxFunction), t.color(C::Term4));
    let (t, errors) = resolve(&appearance("dark", r##"color."syntax.number" = "#010203""##), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(t.color(C::SyntaxNumber), Color::from_rgb8(1, 2, 3));
    assert_eq!(t.color(C::SyntaxConstant), t.color(C::Warn), "constant still follows warn");
}

#[test]
fn line_roles_apply_within_range() {
    let (t, errors) = resolve(&appearance("dark", "line.prose = 2.0\nline.code = 1.2"), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!((t.line(LineRole::Prose), t.line(LineRole::Code), t.line(LineRole::Terminal)), (2.0, 1.2, 1.25));
    set_active(t);
    assert_eq!(line(LineRole::Prose), 2.0);
    let (t, errors) = resolve(&appearance("dark", "line.prose = 9\nline.gap = 1.0\nline.terminal = \"tall\""), Variant::Dark);
    assert_eq!(errors.len(), 3, "{errors:?}");
    assert_eq!(t.lines, builtin_tokens(Variant::Dark).lines);
}

#[test]
fn font_tables_set_weight_style_and_stretch() {
    use iced::font::{Family, Stretch, Style, Weight};
    let (t, errors) = resolve(&appearance("dark", "[font.heading]\nfamily = \"Georgia\"\nweight = \"semibold\"\nstyle = \"italic\"\n"), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(t.font(TextRole::Heading), Font { family: Family::Name("Georgia"), weight: Weight::Semibold, style: Style::Italic, stretch: Stretch::Normal });
    assert_eq!(font_name(t.font(TextRole::Heading)), Some("Georgia"));
    assert_eq!(font_name(t.font(TextRole::Body)), None);
    let (t, errors) = resolve(&appearance("dark", "font.body.weight = \"heavy\"\nfont.title.weight = 1000\nfont.label.style = \"slanted\"\nfont.caption.stretch = \"wide\"\nfont.body.size = 3\nfont.nope = \"Inter\""), Variant::Dark);
    assert_eq!(errors.len(), 6, "{errors:?}");
    assert_eq!(t.text, builtin_tokens(Variant::Dark).text);
    let overrides = "[font.ui]\nfamily = \"Inter\"\nweight = 700\nstretch = \"condensed\"\n[font.title]\nfamily = \"Georgia\"\n";
    let (t, errors) = resolve(&appearance("dark", overrides), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    for role in [TextRole::Heading, TextRole::Body, TextRole::Label, TextRole::Caption] {
        assert_eq!(t.font(role), Font { family: Family::Name("Inter"), weight: Weight::Bold, stretch: Stretch::Condensed, style: Style::Normal }, "{role}");
    }
    assert_eq!(t.font(TextRole::Title), Font { family: Family::Name("Georgia"), weight: Weight::Bold, stretch: Stretch::Condensed, style: Style::Normal }, "role keys apply after font.ui");
    assert_eq!(t.font(TextRole::Mono), Font::MONOSPACE);
}
#[test]
fn line_height_role_spellings_apply() {
    let (t, errors) = resolve(&appearance("dark", r##"[line]
height = 1.3
"height.prose" = 1.8
terminal = 1.3
"##), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!((t.line_height, t.line(LineRole::Prose), t.line(LineRole::Terminal)), (1.3, 1.8, 1.3));
    let (t, errors) = resolve(&appearance("dark", r##"line.height.code = 1.1
line.prose = 1.9
"##), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!((t.line_height, t.line(LineRole::Code), t.line(LineRole::Prose)), (1.3, 1.1, 1.9));
}

#[test]
fn editor_recipe_overrides_input_fieldwise() {
    let t = builtin_tokens(Variant::Dark);
    assert_eq!(t.look(key("editor", "field"), StyleState::Base), t.look(key("input", "field"), StyleState::Base));
    assert_eq!(t.look(key("editor", "field"), StyleState::Focused), t.look(key("input", "field"), StyleState::Focused));
    let (t, errors) = resolve(&appearance("dark", r##"
        style.input.field.base.bg = "raised"
        style.editor.field.focused.bg = "card"
        style.editor.base.radius = "pill"
    "##), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    let base = t.look(key("editor", "field"), StyleState::Base);
    assert_eq!(base.bg, Some(t.color(ColorRole::Raised)));
    assert_eq!(base.border.radius, t.radius(RadiusRole::Pill).into());
    let focused = t.look(key("editor", "field"), StyleState::Focused);
    assert_eq!(focused.bg, Some(t.color(ColorRole::Card)));
    assert_eq!(focused.border.color, t.color(ColorRole::Accent), "unset fields inherit the effective input recipe");
    assert_eq!(focused.border.radius, t.radius(RadiusRole::Pill).into());
    let input = t.look(key("input", "field"), StyleState::Focused);
    assert_eq!(input.bg, Some(t.color(ColorRole::Raised)), "editor overrides must not change the input");
    assert_eq!(input.border.radius, t.radius(RadiusRole::Chip).into());
    assert_eq!(t.look(key("editor", "field"), StyleState::Hover).border.color, t.color(ColorRole::Line), "default hover falls back to the editor base, not the input recipe's hover border");
}

#[test]
fn recipe_shorthand_single_part_component() {
    let (t, errors) = resolve(&appearance("dark", r##"
        style.input.base.bg = "raised"
        style.check.base.border = "accent"
        style.editor.base.bg = "hover"
        style.button.base.bg = "card"
    "##), Variant::Dark);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(t.look(key("input", "field"), StyleState::Base).bg, Some(t.color(ColorRole::Raised)));
    assert_eq!(t.look(key("check", "box"), StyleState::Base).border.color, t.color(ColorRole::Accent));
    assert_eq!(t.look(key("editor", "field"), StyleState::Base).bg, Some(t.color(ColorRole::Hover)), "shorthand resolves to the component's field part");
    assert_eq!(t.look(ButtonKind::Primary.key(), StyleState::Base), builtin_tokens(Variant::Dark).look(ButtonKind::Primary.key(), StyleState::Base));
}

#[test]
fn bare_recipes_parse_and_inherit() {
    let overrides = r##"
        style.input.bare.base.bg = "#101010"
        style.editor.bare.base.bg = "#202020"
        style.input.field.hover.border = "warn"
        style.editor.field.focused.border = "danger"
        style.input.field.base.radius = "card"
    "##;
    let (t, errors) = resolve(&appearance("dark", overrides), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    // Full cascade: editor.bare -> editor.field -> input.field.
    assert_eq!(t.look(key("editor", "bare"), StyleState::Base).bg, Some(Color::from_rgb8(0x20, 0x20, 0x20)));
    assert_eq!(t.look(key("editor", "bare"), StyleState::Focused).bg, Some(Color::from_rgb8(0x20, 0x20, 0x20)), "focused inherits the bare base bg");
    assert_eq!(t.look(key("editor", "bare"), StyleState::Focused).border.color, t.color(ColorRole::Danger), "editor.field focused overrides inherit down");
    assert_eq!(t.look(key("editor", "bare"), StyleState::Base).border.radius, t.radius(RadiusRole::Card).into(), "input.field base changes inherit down");
    assert_eq!(t.look(key("input", "bare"), StyleState::Base).bg, Some(Color::from_rgb8(0x10, 0x10, 0x10)));
    let palette = t.look(key("input", "bare"), StyleState::Hover);
    assert_eq!(palette.bg, Some(Color::from_rgb8(0x10, 0x10, 0x10)));
    assert_eq!(palette.border.color, t.color(ColorRole::Warn), "unset hover fields inherit from the regular input");
}
#[test]
fn field_alias_forms_apply() {
    let (t, errors) = resolve(&appearance("dark", r##"
        style.input.field.base."border.width" = 3
        style.button.primary.base.padding = 9
    "##), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(t.look(key("input", "field"), StyleState::Base).border.width, 3.0, "`border.width` aliases `border_width`");
    let primary = t.look(ButtonKind::Primary.key(), StyleState::Base);
    assert_eq!((primary.padding_x, primary.padding_y), (Some(9.0), Some(9.0)), "single `padding` sets both axes");
    let (_, errors) = resolve(&appearance("dark", r##"style.button.primary.base.padding = "wide""##), Variant::Dark);
    assert_eq!(errors.len(), 1, "{errors:?}");
}
#[test]
fn saves_and_exports_from_folder_themes_carry_fonts() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("star");
    fs::create_dir_all(folder.join("fonts")).unwrap();
    fs::write(folder.join("theme.toml"), "name = \"Star\"\nbase = \"dark\"\ncolor.accent = \"#ff0000\"\nfont.ui = \"Star Sans\"\n").unwrap();
    fs::write(folder.join("fonts").join("StarSans.ttf"), b"font").unwrap();
    assert!(scan_themes(dir.path()).is_empty());
    let (slug, after) = save_as_theme(dir.path(), "Star Copy", &appearance("star", ""), Variant::Dark, false, false).unwrap();
    let saved = dir.path().join(&slug);
    assert!(saved.join("theme.toml").is_file(), "a save from a theme with fonts is a folder theme");
    assert!(saved.join("fonts").join("StarSans.ttf").is_file());
    let saved_font = std::path::absolute(saved.join("fonts").join("StarSans.ttf")).unwrap();
    assert!(user_themes().iter().any(|t| t.id == slug && t.fonts == std::slice::from_ref(&saved_font)));
    let (set, errors) = resolve(&after, Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    let xid = export_theme(dir.path(), "Star Export", &set).unwrap();
    let out = dir.path().join(&xid);
    assert!(out.join("theme.toml").is_file(), "an export of a theme with fonts is a folder theme");
    assert!(out.join("fonts").join("StarSans.ttf").is_file());
    assert!(user_themes().iter().any(|t| t.id == xid && t.fonts == vec![std::path::absolute(out.join("fonts").join("StarSans.ttf")).unwrap()]));
}

#[test]
fn save_preserves_cross_layer_precedence() {
    let dir = tempfile::tempdir().unwrap();
    write_theme(dir.path(), "prec", "name = \"Prec\"\nbase = \"dark\"\ncolor.accent = \"ok@0.5\"\ncolor.\"line.strong\" = \"#010203\"\nstyle.input.field.base.bg = \"side\"\n[font]\ntitle = \"Georgia\"\n");
    assert!(scan_themes(dir.path()).is_empty());
    // The profile overrides both `ok` and the ui font. The theme's `accent = "ok"` must keep the
    // theme's ok, while the title font must follow the profile's ui font (ui wins over role keys).
    let before = appearance("prec", r##"
        color.ok = "#00ff00"
        color.line = "#008800"
        style.input.base.bg = "card"
        font.ui = "Inter"
    "##);
    let (set_before, errors) = resolve(&before, Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(set_before.color(ColorRole::Accent), Color::from_rgba8(0x6f, 0xbf, 0x73, 0.5), "uses theme-layer ok and preserves alpha");
    let (slug, after) = save_as_theme(dir.path(), "Prec Save", &before, Variant::Dark, true, false).unwrap();
    let saved: toml::Table = toml::from_str(&fs::read_to_string(dir.path().join(format!("{slug}.toml"))).unwrap()).unwrap();
    assert!(after.overrides.is_empty(), "{:?}", after.overrides);
    assert_eq!(override_value(&saved, "font.title"), Some(&toml::Value::String("Inter".into())));
    assert_eq!(override_value(&saved, "font.ui"), None);
    let (set_after, errors) = resolve(&after, Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(set_after, set_before);
}

#[test]
fn save_removes_quoted_and_nested_override_forms() {
    let dir = tempfile::tempdir().unwrap();
    let overrides = r##"
        "color.line.strong" = "#010203"
        [font.heading]
        family = "Georgia"
        weight = "bold"
    "##;
    let before = appearance("dark", overrides);
    let (set_before, errors) = resolve(&before, Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    let (_, after) = save_as_theme(dir.path(), "Quoted", &before, Variant::Dark, true, false).unwrap();
    assert!(after.overrides.is_empty(), "{:?}", after.overrides);
    let (set_after, errors) = resolve(&after, Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(set_after, set_before);
}

#[test]
fn export_preserves_resolved_colours() {
    let (t, errors) = resolve(&appearance("dark", r##"color.accent = "ok@0.5""##), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    let dir = tempfile::tempdir().unwrap();
    let id = export_theme(dir.path(), "Semantic", &t).unwrap();
    let (again, errors) = resolve(&appearance(&id, ""), Variant::Light);
    assert!(errors.is_empty(), "{errors:?}");
    for role in ColorRole::ALL {
        let (a, b) = (again.color(*role), t.color(*role));
        assert_eq!(a, b, "{role}");
    }
    assert_eq!(again.text(TextRole::Body), t.text(TextRole::Body));
    assert_eq!(again.space(SpaceRole::M), t.space(SpaceRole::M));
    assert_eq!(again.export_table(), t.export_table());
}

#[test]
fn docs_cover_every_key() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/themes.md");
    let doc = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    // Split the doc into sections by markdown headings so a key can't pass from the wrong section.
    let mut sections: Vec<(String, String)> = Vec::new();
    let mut heading = String::new();
    let mut body = String::new();
    let flush = |heading: &mut String, body: &mut String, sections: &mut Vec<(String, String)>| {
        if !heading.is_empty() { sections.push((std::mem::take(heading), std::mem::take(body))); }
    };
    for line in doc.lines() {
        if let Some(h) = line.strip_prefix("##") {
            flush(&mut heading, &mut body, &mut sections);
            heading = h.trim().to_owned();
        } else {
            body.push_str(line);
            body.push('\n');
        }
    }
    flush(&mut heading, &mut body, &mut sections);
    let has = |needle: &str, wanted: &[&str]| sections.iter().any(|(h, b)| wanted.iter().any(|w| h.contains(w)) && b.contains(&format!("`{needle}`")));
    let mut missing = Vec::new();
    let mut check_in = |needle: &str, wanted: &[&str]| {
        if !has(needle, wanted) { missing.push(format!("`{needle}` ({})", wanted.join("/"))); }
    };
    for role in ColorRole::ALL {
        let section: &[&str] = if role.as_str().starts_with("syntax.") { &["Syntax colours"] } else { &["Colour", "Colors"] };
        check_in(role.as_str(), section);
    }
    for role in TextRole::ALL { check_in(role.as_str(), &["Text sizes"]); }
    check_in("ui", &["Fonts"]);
    for field in ["family", "weight", "style", "stretch"] { check_in(field, &["Fonts"]); }
    for role in LineRole::ALL { check_in(role.as_str(), &["Scale and line height"]); }
    check_in("height", &["Scale and line height"]);
    check_in("scale.text", &["Scale and line height"]);
    check_in("scale.space", &["Scale and line height"]);
    for role in SpaceRole::ALL { check_in(role.as_str(), &["Space"]); }
    for role in RadiusRole::ALL { check_in(role.as_str(), &["Radius"]); }
    for role in AlphaRole::ALL { check_in(role.as_str(), &["Alpha"]); }
    for role in LayoutRole::ALL { check_in(role.as_str(), &["Layout"]); }
    check_in("name", &["Required and optional top-level keys"]);
    check_in("base", &["Required and optional top-level keys"]);
    for form in ["#rrggbb", "#rrggbbaa", "role@alpha-role", "role@number"] { check_in(form, &["Value syntax"]); }
    for k in ["opacity", "backdrop", "caption.bg", "caption.fg", "border", "plain"] { check_in(k, &["Window"]); }
    for k in ["image", "fit", "align", "tint", "attach", "min_contrast", "angle", "stops", "kind", "color", "spacing", "size", "seed"] { check_in(k, &["Background"]); }
    for v in GroundFit::VALUES { check_in(v, &["Background"]); }
    for v in GroundAlign::VALUES { check_in(v, &["Background"]); }
    for v in GroundAttach::VALUES { check_in(v, &["Background"]); }
    for v in PatternKind::VALUES { check_in(v, &["Background"]); }
    for v in Backdrop::VALUES { check_in(v, &["Window"]); }
    check_in("system", &["Window"]);
    check_in("shimmer.cycle", &["Motion"]);
    check_in("shimmer.band", &["Motion"]);
    check_in("spinner.turns", &["Motion"]);
    check_in("frame", &["Motion"]);
    check_in("extends", &["Required and optional top-level keys"]);
    // Style recipes: components/parts, states and fields live between "Style recipes" and the next top-level section.
    let style_tail = doc.split_once("\n## Style recipes").and_then(|(_, rest)| rest.split_once("\n## ").map(|(style, _)| style)).unwrap_or("");
    for key in builtin_tokens(Variant::Dark).styles.keys() {
        let k = format!("{}.{}", key.component, key.part);
        if !style_tail.contains(&format!("`{k}`")) { missing.push(format!("`{k}` (style recipes)")); }
    }
    for state in StyleState::ALL {
        if !style_tail.contains(&format!("`{}`", state.as_str())) { missing.push(format!("`{}` (style recipes)", state.as_str())); }
    }
    for field in ["bg", "fg", "border", "border_width", "border.width", "radius", "shadow", "shadow_x", "shadow_y", "shadow_blur", "padding", "padding_x", "padding_y"] {
        if !style_tail.contains(&format!("`{field}`")) { missing.push(format!("`{field}` (style recipes)")); }
    }
    assert!(missing.is_empty(), "docs/themes.md is missing these keys:\n{}\nUpdate docs/themes.md.", missing.join("\n"));
    let all_keys = sections.iter().find(|(h, _)| h.contains("All keys")).expect("docs/themes.md has an `## All keys` section");
    for needle in [
        "extends",
        "window.opacity", "window.backdrop", "window.caption.bg", "window.caption.fg", "window.border", "window.plain",
        "window.ground.image", "window.ground.fit", "window.ground.align", "window.ground.opacity", "window.ground.tint", "window.ground.attach", "window.ground.min_contrast",
        "window.ground.gradient.angle", "window.ground.gradient.stops",
        "window.ground.pattern.kind", "window.ground.pattern.color", "window.ground.pattern.spacing", "window.ground.pattern.size", "window.ground.pattern.seed",
        "icon.stroke", "icon.scale", "icon.set",
        "motion.shimmer.cycle", "motion.shimmer.band", "motion.spinner.turns", "motion.frame",
        "color.shimmer.base", "color.shimmer.peak", "color.shimmer.mid", "color.loader",
    ] {
        assert!(all_keys.1.contains(&format!("`{needle}`")), "`{needle}` missing from the All keys list");
    }
    // The worked example must parse as TOML and apply cleanly once name/base are stripped.
    let worked = sections.iter().find(|(h, _)| h.contains("Worked example")).map(|(_, b)| b.clone()).expect("worked example section");
    let start = worked.find("```toml").map(|i| i + 7).expect("toml block");
    let end = worked[start..].find("```").map(|i| start + i).expect("end of block");
    let mut table: toml::Table = toml::from_str(&worked[start..end]).expect("worked example parses as TOML");
    table.remove("name");
    table.remove("base");
    let mut t = (*builtin_tokens(Variant::Dark)).clone();
    let errors = t.apply_table(&table);
    assert!(errors.is_empty(), "worked example applies cleanly: {errors:?}");
}
const RICH: &str = r##"
    color.accent = "#123456"
    color."syntax.keyword" = "#ff0000"
    color.hover = "accent@0.5"
    radius.card = 20
    alpha.tint = 0.3
    text.body = 15
    space.m = 10
    layout."nav.width" = 300
    scale.text = 1.25
    scale.space = 1.5
    line.height = 1.4
    line.prose = 1.8
    style.button.ghost.hover.bg = "danger@tint"
    style.button.primary.base.padding_x = 6
    style.button.primary.base.shadow_x = -1
    style.meter.fill.base.bg = "ok@0.5"
    [font.heading]
    family = "Georgia"
    weight = "semibold"
    style = "italic"
    [font.mono]
    family = "Fira Code"
"##;

#[test]
fn export_table_round_trips() {
    let (t, errors) = resolve(&appearance("dark", RICH), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    let first = t.export_table();
    assert_eq!(override_value(&first, "color.line.strong"), Some(&toml::Value::String(hex_string(t.color(ColorRole::LineStrong)))));
    assert_eq!(override_value(&first, "color.syntax.string"), Some(&toml::Value::String(hex_string(t.color(ColorRole::Term2)))));
    assert_eq!(override_value(&first, "font.body"), Some(&toml::Value::String("default".into())));
    assert_eq!(override_value(&first, "font.heading.weight"), Some(&toml::Value::String("semibold".into())));
    assert_eq!(override_value(&first, "style.button.ghost.hover.bg"), Some(&toml::Value::String("danger@tint".into())));
    assert_eq!(override_value(&first, "style.meter.fill.base.bg"), Some(&toml::Value::String("ok@0.5".into())));
    assert_eq!(override_value(&first, "alpha.tint"), Some(&toml::Value::Float(0.3)));
    let dir = tempfile::tempdir().unwrap();
    let id = export_theme(dir.path(), "Exported Look", &t).unwrap();
    assert_eq!(id, "exported-look");
    assert!(user_themes().iter().any(|u| u.id == id && u.base == Variant::Dark));
    let (again, errors) = resolve(&appearance(&id, ""), Variant::Light);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(again.export_table(), first);
    assert_eq!(again.font(TextRole::Heading), t.font(TextRole::Heading));
    assert_eq!(again.look(ButtonKind::Primary.key(), StyleState::Base), t.look(ButtonKind::Primary.key(), StyleState::Base));
}

#[test]
fn save_as_theme_can_include_fonts_and_sizing() {
    let dir = tempfile::tempdir().unwrap();
    let before = appearance("dark", RICH);
    let (set_before, errors) = resolve(&before, Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    let (id, after) = save_as_theme(dir.path(), "Everything", &before, Variant::Dark, true, false).unwrap();
    assert!(after.overrides.is_empty(), "{:?}", after.overrides);
    let saved: toml::Table = toml::from_str(&fs::read_to_string(dir.path().join(format!("{id}.toml"))).unwrap()).unwrap();
    for k in ["font.heading.family", "text.body", "space.m", "scale.text", "layout.nav.width", "line.prose", "line.height", "color.accent"] {
        assert!(override_value(&saved, k).is_some(), "{k} missing from {saved:?}");
    }
    let (set_after, errors) = resolve(&after, Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(set_after, set_before);
    assert_eq!(theme_value(&id, "space.m"), Some(toml::Value::Integer(10)));
    assert_eq!(theme_value(&id, "space.l"), None);
}
#[test]
fn save_without_sizing_keeps_theme_sizing_and_profile_overrides() {
    let dir = tempfile::tempdir().unwrap();
    write_theme(dir.path(), "sized", "name = \"Sized\"\nbase = \"dark\"\ntext.body = 17\nscale.text = 1.2\nfont.title = \"Georgia\"\ncolor.accent = \"#123456\"\n");
    assert!(scan_themes(dir.path()).is_empty());
    let before = appearance("sized", r##"
        text.body = 20
        font.ui = "Inter"
    "##);
    let (set_before, errors) = resolve(&before, Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    let (slug, after) = save_as_theme(dir.path(), "Sized Save", &before, Variant::Dark, false, false).unwrap();
    let saved: toml::Table = toml::from_str(&fs::read_to_string(dir.path().join(format!("{slug}.toml"))).unwrap()).unwrap();
    // With "Include fonts and sizing" off, the theme's own sizing keys stay in the theme and the
    // profile's sizing overrides stay in the profile; resolution is unchanged.
    assert_eq!(override_value(&saved, "text.body"), Some(&toml::Value::Integer(17)));
    assert_eq!(override_value(&saved, "scale.text"), Some(&toml::Value::Float(1.2)));
    assert_eq!(override_value(&saved, "font.title"), Some(&toml::Value::String("Georgia".into())));
    assert_eq!(override_value(&saved, "font.ui"), None);
    assert!(after.overrides.contains_key("text"), "{:?}", after.overrides);
    assert!(after.overrides.contains_key("font"), "{:?}", after.overrides);
    let (set_after, errors) = resolve(&after, Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(set_after, set_before);
}

#[test]
fn folder_themes_scan_with_fonts_and_delete() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("space");
    fs::create_dir_all(folder.join("fonts")).unwrap();
    fs::write(folder.join("theme.toml"), "name = \"Space\"\nbase = \"dark\"\ncolor.accent = \"#ff0000\"\nfont.ui = \"Space Grotesk\"\n").unwrap();
    fs::write(folder.join("fonts").join("A.TTF"), b"font").unwrap();
    fs::write(folder.join("fonts").join("b.otf"), b"font").unwrap();
    fs::write(folder.join("fonts").join("readme.txt"), b"not a font").unwrap();
    fs::create_dir_all(dir.path().join("empty")).unwrap();
    let notices = scan_themes(dir.path());
    assert!(notices.is_empty(), "{notices:?}");
    let want = vec![std::path::absolute(folder.join("fonts").join("A.TTF")).unwrap(), std::path::absolute(folder.join("fonts").join("b.otf")).unwrap()];
    let space = user_themes().into_iter().find(|t| t.id == "space").expect("folder theme scanned");
    assert_eq!((space.name.as_str(), space.base, &space.fonts), ("Space", Variant::Dark, &want));
    assert_eq!(user_themes().len(), 1, "folders without theme.toml are ignored");
    assert_eq!(theme_font_files(), want);
    assert_eq!(theme_value("space", "color.accent"), Some(toml::Value::String("#ff0000".into())));
    let (t, errors) = resolve(&appearance("space", ""), Variant::Light);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!((t.variant, t.color(ColorRole::Accent)), (Variant::Dark, Color::from_rgb8(255, 0, 0)));
    assert_eq!(font_name(t.font(TextRole::Body)), Some("Space Grotesk"));
    assert!(themes_stamp(dir.path()).is_some());
    let (taken, _) = save_as_theme(dir.path(), "Space", &appearance("dark", ""), Variant::Dark, false, false).unwrap();
    assert_eq!(taken, "space-2", "an existing folder takes the slug");
    delete_theme(dir.path(), "space").unwrap();
    assert!(!folder.exists());
    assert!(!user_themes().iter().any(|t| t.id == "space"));
    assert!(delete_theme(dir.path(), "../escape").is_err());
    let twin = dir.path().join("twin");
    fs::create_dir_all(&twin).unwrap();
    fs::write(twin.join("theme.toml"), "base = \"light\"\n").unwrap();
    write_theme(dir.path(), "twin", "base = \"dark\"\n");
    let notices = scan_themes(dir.path());
    assert!(notices.iter().any(|n| n.contains("twin") && n.contains("folder")), "{notices:?}");
    let twin_theme = user_themes().into_iter().find(|t| t.id == "twin").unwrap();
    assert_eq!(twin_theme.base, Variant::Dark, "the file wins over a same-id folder");
}
fn folder_theme(dir: &Path, id: &str, body: &str) -> std::path::PathBuf {
    let folder = dir.join(id);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("theme.toml"), body).unwrap();
    folder
}
/// Compares two token sets semantically: colours through `color()` (fallbacks resolve), assets by
/// file name (export/save copy them into new folders), and everything else fieldwise.
fn assert_equivalent_tokens(a: &TokenSet, b: &TokenSet) {
    assert_eq!(a.variant, b.variant);
    for r in ColorRole::ALL { assert_eq!(a.color(*r), b.color(*r), "{r}"); }
    assert_eq!(a.text, b.text);
    assert_eq!(a.space, b.space);
    assert_eq!(a.radii, b.radii);
    assert_eq!(a.alphas, b.alphas);
    assert_eq!(a.layout, b.layout);
    assert_eq!(a.line_height, b.line_height);
    assert_eq!(a.lines, b.lines);
    assert_eq!(a.text_scale, b.text_scale);
    assert_eq!(a.space_scale, b.space_scale);
    assert_eq!(a.fonts, b.fonts);
    assert_eq!(a.styles, b.styles);
    assert_eq!(a.window, b.window);
    match (&a.icon.dir, &b.icon.dir) {
        (Some(da), Some(db)) => assert_eq!(da.file_name(), db.file_name(), "icon dir"),
        (a, b) => assert_eq!(a.is_some(), b.is_some(), "icon dir presence"),
    }
    assert_eq!(a.motion, b.motion);
    match (&a.ground, &b.ground) {
        (Some(ga), Some(gb)) => {
            assert_eq!(ga.image.as_ref().and_then(|p| p.file_name()), gb.image.as_ref().and_then(|p| p.file_name()), "ground image file");
            assert_eq!(ga.fit, gb.fit);
            assert_eq!(ga.align, gb.align);
            assert_eq!(ga.opacity, gb.opacity);
            assert_eq!(ga.tint, gb.tint);
            assert_eq!(ga.attach, gb.attach);
            assert_eq!(ga.gradient, gb.gradient);
            assert_eq!(ga.pattern, gb.pattern);
            assert_eq!(ga.min_contrast, gb.min_contrast);
        }
        (a, b) => assert_eq!(a.is_some(), b.is_some(), "ground presence"),
    }
}

#[test]
fn ground_alias_normalises_and_canonical_wins_per_key() {
    let dir = tempfile::tempdir().unwrap();
    let folder = folder_theme(dir.path(), "alias", r##"
        name = "Alias"
        base = "dark"
        [ground]
        image = "images/starfield.jpg"
        opacity = 0.5
        min_contrast = -1
        [window.ground]
        fit = "contain"
        image = "images/other.png"
    "##);
    fs::create_dir_all(folder.join("images")).unwrap();
    fs::write(folder.join("images").join("starfield.jpg"), b"img").unwrap();
    fs::write(folder.join("images").join("other.png"), b"img").unwrap();
    assert!(scan_themes(dir.path()).is_empty());
    let (t, errors) = resolve(&appearance("alias", ""), Variant::Dark);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].to_string().contains("min_contrast"), "{errors:?}");
    let g = t.active_ground().expect("ground active");
    assert_eq!(g.image, Some(canonicalize(folder.join("images").join("other.png")).unwrap()), "canonical window.ground.image wins");
    assert_eq!(g.fit, GroundFit::Contain, "canonical window.ground.fit applies");
    assert_eq!(g.opacity, 0.5, "alias-only key combines");
    assert_eq!(g.min_contrast, 4.5, "bad alias key skipped, default kept");
}

#[test]
fn every_new_key_parses_and_applies() {
    let dir = tempfile::tempdir().unwrap();
    let folder = folder_theme(dir.path(), "rich", r##"
        name = "Rich"
        base = "dark"
        [window]
        opacity = 0.8
        backdrop = "mica-alt"
        border = "line"
        [window.caption]
        bg = "side"
        fg = "text"
        [window.ground]
        image = "images/starfield.png"
        fit = "tile"
        align = "top-left"
        opacity = 0.7
        tint = "text@0.3"
        attach = "tile"
        min_contrast = 0
        [window.ground.gradient]
        angle = 160
        stops = ["#000000", "#0a0f2a99", "#1a0b2e"]
        [window.ground.pattern]
        kind = "dots"
        color = "text@0.08"
        spacing = 24
        size = 1.5
        seed = 7
        [icon]
        stroke = 1.5
        scale = 1.1
        set = "custom"
        [motion]
        shimmer.cycle = 1800
        shimmer.band = 3.0
        spinner.turns = 2.0
        frame = 90
    "##);
    fs::create_dir_all(folder.join("images")).unwrap();
    fs::write(folder.join("images").join("starfield.png"), b"img").unwrap();
    fs::create_dir_all(folder.join("icons")).unwrap();
    fs::write(folder.join("icons").join("check.svg"), b"<svg/>").unwrap();
    assert!(scan_themes(dir.path()).is_empty());
    let (t, errors) = resolve(&appearance("rich", ""), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(t.window.opacity, 0.8);
    assert_eq!(t.window.backdrop, Backdrop::MicaAlt);
    assert_eq!(t.window.border, ChromePaint::Paint(Paint::Role(ColorRole::Line)));
    assert_eq!(t.window.caption_bg, ChromePaint::Paint(Paint::Role(ColorRole::Side)));
    assert_eq!(t.window.caption_fg, ChromePaint::Paint(Paint::Role(ColorRole::Text)));
    let g = t.active_ground().expect("ground active");
    assert_eq!(g.image, Some(canonicalize(folder.join("images").join("starfield.png")).unwrap()));
    assert_eq!((g.fit, g.align, g.opacity, g.attach, g.min_contrast), (GroundFit::Tile, GroundAlign::TopLeft, 0.7, GroundAttach::Tile, 0.0));
    assert_eq!(g.tint, Some(Paint::Scaled(ColorRole::Text, 0.3)));
    let grad = g.gradient.as_ref().expect("gradient");
    assert_eq!(grad.angle, 160.0);
    assert_eq!(grad.stops.len(), 3);
    assert_eq!((grad.stops[0].1, grad.stops[1].1, grad.stops[2].1), (0.0, 0.5, 1.0), "evenly spaced");
    assert_eq!(grad.stops[0].0, Paint::Literal(Color::from_rgb8(0, 0, 0)));
    let pat = g.pattern.as_ref().expect("pattern");
    assert_eq!(pat.kind, PatternKind::Dots);
    assert_eq!((pat.spacing, pat.size, pat.seed), (24.0, 1.5, 7));
    assert_eq!(t.icon.stroke, Some(1.5));
    assert_eq!(t.icon.scale, 1.1);
    assert_eq!(t.icon.dir, Some(folder.join("icons")));
    assert_eq!((t.motion.shimmer_cycle_ms, t.motion.shimmer_band, t.motion.spinner_turns, t.motion.frame_ms), (1800, 3.0, 2.0, 90));
    assert_eq!(t.color(ColorRole::ShimmerBase), t.color(ColorRole::Text2));
    assert_eq!(t.color(ColorRole::ShimmerPeak), t.color(ColorRole::Accent));
    assert_eq!(t.color(ColorRole::ShimmerMid), t.color(ColorRole::Accent).scale_alpha(t.alpha(AlphaRole::Muted)));
    assert_eq!(t.color(ColorRole::Loader), t.color(ColorRole::Accent));
    assert_eq!(t.color(ColorRole::Done), t.color(ColorRole::Ok));
}

#[test]
fn bad_new_values_report_each_and_skip() {
    let overrides = r##"
        window.opacity = 2.0
        window.backdrop = "glass"
        window.caption.bg = 3
        window.plain = "yes"
        window.ground.image = "../evil.png"
        window.ground.align = "sideways"
        window.ground.opacity = 9
        window.ground.gradient.stops = ["#000"]
        window.ground.pattern.size = 0
        window.ground.pattern.seed = 1.5
        icon.stroke = true
        icon.scale = 9
        icon.set = "custom"
        motion.shimmer.cycle = 50
        motion.shimmer.band = 0.1
        motion.spinner.turns = 9
        motion.frame = 10
    "##;
    let (t, errors) = resolve(&appearance("dark", overrides), Variant::Dark);
    assert_eq!(errors.len(), 17, "{errors:?}");
    assert!(t.ground.is_none(), "all ground keys bad -> no ground");
    assert_eq!(t.window, WindowSpec::default());
    assert_eq!(t.icon, IconSpec::default());
    assert_eq!(t.motion, MotionSpec::default());
    let (t, errors) = resolve(&appearance("dark", "window.plain = true\n"), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(t.window.plain);
}

#[test]
fn themes_without_new_keys_match_todays_token_set() {
    let (t, errors) = resolve(&appearance("dark", ""), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(t.active_ground().is_none());
    assert_eq!(t.window_opacity(), 1.0);
    assert_eq!(t.window_backdrop(), Backdrop::None);
    assert_eq!(t.chrome(ChromePaint::System), None);
    assert_eq!(t.chrome(ChromePaint::Paint(Paint::Role(ColorRole::Accent))), Some(t.color(ColorRole::Accent)));
    let base = builtin_tokens(Variant::Dark);
    assert_eq!(t.window, WindowSpec::default());
    assert_eq!(t.icon, IconSpec::default());
    assert_eq!(t.motion, MotionSpec::default());
    assert!(t.ground.is_none());
    for r in ColorRole::ALL { assert_eq!(t.color(*r), base.color(*r), "{r}"); }
    assert_eq!(t.look(key("container", "ground"), StyleState::Base).bg, Some(base.color(ColorRole::Ground)), "no ground -> opaque container.ground");
}

#[test]
fn extends_child_changes_only_accent() {
    let dir = tempfile::tempdir().unwrap();
    folder_theme(dir.path(), "parent", r##"
        name = "Parent"
        base = "light"
        color.accent = "#123456"
        color.side = "#abcdef"
        window.opacity = 0.9
    "##);
    folder_theme(dir.path(), "child", r##"
        name = "Child"
        extends = "parent"
        color.accent = "#ff0000"
    "##);
    assert!(scan_themes(dir.path()).is_empty());
    let (child_set, errors) = resolve(&appearance("child", ""), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    let (parent_set, errors) = resolve(&appearance("parent", ""), Variant::Light);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(child_set.variant, Variant::Light, "base comes from the parent chain");
    assert_eq!(child_set.color(ColorRole::Accent), Color::from_rgb8(255, 0, 0));
    for r in ColorRole::ALL {
        if matches!(*r, ColorRole::Accent | ColorRole::ShimmerPeak | ColorRole::ShimmerMid | ColorRole::Loader) { continue }
        assert_eq!(child_set.color(*r), parent_set.color(*r), "{r}");
    }
    assert_eq!(child_set.window, parent_set.window);
    assert_eq!(child_set.motion, parent_set.motion);
    assert_eq!(child_set.ground, parent_set.ground);
    assert_eq!(child_set.icon, parent_set.icon);
    let chain = theme_chain("child");
    assert_eq!(chain.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), vec!["parent", "child"]);
    let chain = theme_chain("parent");
    assert_eq!(chain.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), vec!["parent"]);
    assert_eq!(theme_children("parent"), vec!["child".to_string()]);
}

#[test]
fn extends_cycles_notice_once_and_skip_all() {
    for (kind, links) in [
        ("self", &[("a", "a")][..]),
        ("two", &[("a", "b"), ("b", "a")][..]),
        ("three", &[("a", "b"), ("b", "c"), ("c", "a")][..]),
    ] {
        let dir = tempfile::tempdir().unwrap();
        for (id, ext) in links {
            write_theme(dir.path(), id, &format!("extends = \"{ext}\"\n"));
        }
        let notices = scan_themes(dir.path());
        assert_eq!(notices.len(), 1, "{kind}: {notices:?}");
        assert!(notices[0].contains("cycle"), "{kind}: {notices:?}");
        assert!(user_themes().is_empty(), "{kind}: {notices:?}");
    }
}

#[test]
fn extends_validation_rejects_missing_parent_depth_reserved_and_both() {
    let dir = tempfile::tempdir().unwrap();
    write_theme(dir.path(), "orphan", "extends = \"ghost\"\n");
    write_theme(dir.path(), "deep1", "base = \"dark\"\n");
    for i in 2..=9 {
        write_theme(dir.path(), &format!("deep{i}"), &format!("extends = \"deep{}\"\n", i - 1));
    }
    write_theme(dir.path(), "reserved", "extends = \"dark\"\n");
    write_theme(dir.path(), "both", "base = \"dark\"\nextends = \"deep1\"\n");
    let notices = scan_themes(dir.path());
    assert!(notices.iter().any(|n| n.contains("orphan") && n.contains("ghost")), "{notices:?}");
    assert!(notices.iter().any(|n| n.contains("deep9") && n.contains("8")), "{notices:?}");
    assert!(notices.iter().any(|n| n.contains("reserved") && n.contains("dark")), "{notices:?}");
    assert!(notices.iter().any(|n| n.contains("both")), "{notices:?}");
    assert!(user_themes().iter().any(|t| t.id == "deep8"), "depth 8 chain is allowed");
    assert!(!user_themes().iter().any(|t| t.id == "deep9"), "depth 9 chain refused");
    assert!(!user_themes().iter().any(|t| t.id == "orphan"));
    assert!(!user_themes().iter().any(|t| t.id == "reserved"));
    assert!(!user_themes().iter().any(|t| t.id == "both"));
}

#[test]
fn ground_image_paths_escape_refused() {
    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("outside.png");
    fs::write(&outside, b"img").unwrap();
    let abs = std::path::absolute(&outside).unwrap();
    let cases = [
        ("dotdot", "../outside.png"),
        ("abs", abs.to_str().unwrap()),
        ("dotdot-nested", "images/../../outside.png"),
        ("missing", "images/nope.png"),
    ];
    for (id, rel) in cases {
        folder_theme(dir.path(), id, &format!("name = \"X\"\nbase = \"dark\"\n[window.ground]\nimage = '{rel}'\n"));
        let notices = scan_themes(dir.path());
        assert!(notices.is_empty(), "{notices:?}");
        let (t, errors) = resolve(&appearance(id, ""), Variant::Dark);
        assert_eq!(errors.len(), 1, "{id}: {errors:?}");
        assert!(errors[0].to_string().contains("window.ground.image"), "{id}: {errors:?}");
        assert!(t.ground.is_none(), "{id}: {errors:?}");
    }
}

#[test]
fn container_ground_transparent_only_while_ground_active() {
    let (plain, errors) = resolve(&appearance("dark", ""), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(plain.look(key("container", "ground"), StyleState::Base).bg, Some(plain.color(ColorRole::Ground)));
    let dir = tempfile::tempdir().unwrap();
    folder_theme(dir.path(), "g", "name = \"G\"\nbase = \"dark\"\n[window.ground]\nfit = \"cover\"\n");
    assert!(scan_themes(dir.path()).is_empty());
    let (with, errors) = resolve(&appearance("g", ""), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(with.look(key("container", "ground"), StyleState::Base).bg, None, "built-in ground bg becomes transparent while a ground is active");
    let (explicit, errors) = resolve(&appearance("g", "style.container.ground.base.bg = \"card\"\n"), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(explicit.look(key("container", "ground"), StyleState::Base).bg, Some(explicit.color(ColorRole::Card)), "explicit recipe bg survives");
    let (plain_override, errors) = resolve(&appearance("g", "window.plain = true\n"), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(plain_override.active_ground().is_none());
    assert_eq!(plain_override.window_opacity(), 1.0);
    assert_eq!(plain_override.window_backdrop(), Backdrop::None);
    assert_eq!(plain_override.look(key("container", "ground"), StyleState::Base).bg, Some(plain_override.color(ColorRole::Ground)));
}

#[test]
fn profile_ground_image_and_custom_icons_need_folder_themes() {
    let (t, errors) = resolve(&appearance("dark", "window.ground.image = \"images/x.png\"\nicon.set = \"custom\"\n"), Variant::Dark);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(errors[0].to_string().contains("needs a folder theme"), "{errors:?}");
    assert!(t.ground.is_none());
    assert!(t.icon.dir.is_none());
    let (t, errors) = resolve(&appearance("dark", "icon.set = \"lucide\"\n"), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(t.icon.dir.is_none());
}

#[test]
fn save_and_export_copy_images_and_icons() {
    let dir = tempfile::tempdir().unwrap();
    let folder = folder_theme(dir.path(), "src", r##"
        name = "Src"
        base = "dark"
        [window.ground]
        image = "images/starfield.png"
        [icon]
        set = "custom"
    "##);
    fs::create_dir_all(folder.join("images")).unwrap();
    fs::create_dir_all(folder.join("icons")).unwrap();
    fs::write(folder.join("images").join("starfield.png"), b"img").unwrap();
    fs::write(folder.join("icons").join("check.svg"), b"<svg/>").unwrap();
    assert!(scan_themes(dir.path()).is_empty());
    let before = appearance("src", "");
    let (set_before, errors) = resolve(&before, Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");

    let xid = export_theme(dir.path(), "Src Export", &set_before).unwrap();
    let xfolder = dir.path().join(&xid);
    assert!(xfolder.join("theme.toml").is_file(), "export with assets is a folder theme");
    assert!(xfolder.join("images").join("starfield.png").is_file());
    assert!(xfolder.join("icons").join("check.svg").is_file());
    let (again, errors) = resolve(&appearance(&xid, ""), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_equivalent_tokens(&again, &set_before);
    assert_eq!(again.ground.as_ref().unwrap().image, Some(canonicalize(xfolder.join("images").join("starfield.png")).unwrap()));
    assert_eq!(again.icon.dir, Some(std::path::absolute(xfolder.join("icons")).unwrap()));

    let (sid, after) = save_as_theme(dir.path(), "Src Save", &before, Variant::Dark, false, false).unwrap();
    let sfolder = dir.path().join(&sid);
    assert!(sfolder.join("theme.toml").is_file());
    assert!(sfolder.join("images").join("starfield.png").is_file());
    assert!(sfolder.join("icons").join("check.svg").is_file());
    let (resaved, errors) = resolve(&after, Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_equivalent_tokens(&resaved, &set_before);

    let before = appearance("src", r##"color.accent = "#00ff00""##);
    let (set_extend, errors) = resolve(&before, Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    let (eid, after) = save_as_theme(dir.path(), "Src Extend", &before, Variant::Dark, false, true).unwrap();
    let saved: toml::Table = toml::from_str(&fs::read_to_string(dir.path().join(format!("{eid}.toml"))).unwrap()).unwrap();
    assert_eq!(saved.get("extends"), Some(&toml::Value::String("src".into())));
    assert_eq!(override_value(&saved, "color.accent"), Some(&toml::Value::String("#00ff00".into())));
    assert_eq!(override_value(&saved, "window.ground.image"), None, "extend moves only overrides");
    let (resolved, errors) = resolve(&after, Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    let mut expected = set_extend.clone();
    if let (Some(g), Some(eg)) = (&mut expected.ground, resolved.ground.as_ref()) {
        g.image = eg.image.clone();
    }
    assert_eq!(resolved, expected);
    let (bid, _) = save_as_theme(dir.path(), "Dark Extend", &appearance("dark", "color.accent = \"#ff0000\"\n"), Variant::Dark, false, true).unwrap();
    let btable: toml::Table = toml::from_str(&fs::read_to_string(dir.path().join(format!("{bid}.toml"))).unwrap()).unwrap();
    assert!(btable.get("extends").is_none(), "{btable:?}");
}

#[test]
fn export_table_covers_new_keys_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let folder = folder_theme(dir.path(), "tbl", r##"
        name = "Tbl"
        base = "dark"
        [window]
        opacity = 0.7
        backdrop = "acrylic"
        border = "line"
        [window.ground]
        image = "images/starfield.png"
        fit = "contain"
        align = "bottom-right"
        opacity = 0.6
        tint = "text"
        attach = "tile"
        [window.ground.gradient]
        angle = 90
        stops = ["#000000", "#ffffff"]
        [window.ground.pattern]
        kind = "stars"
        color = "text@0.08"
        spacing = 32
        size = 2.0
        seed = 3
        [icon]
        stroke = 2.0
        scale = 1.2
        set = "custom"
        [motion]
        shimmer.cycle = 900
        shimmer.band = 5.0
        spinner.turns = 3.0
        frame = 60
    "##);
    fs::create_dir_all(folder.join("images")).unwrap();
    fs::create_dir_all(folder.join("icons")).unwrap();
    fs::write(folder.join("images").join("starfield.png"), b"img").unwrap();
    fs::write(folder.join("icons").join("check.svg"), b"<svg/>").unwrap();
    assert!(scan_themes(dir.path()).is_empty());
    let (set, errors) = resolve(&appearance("tbl", ""), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    let table = set.export_table();
    assert_eq!(override_value(&table, "window.opacity"), Some(&toml::Value::Float(0.7)));
    assert_eq!(override_value(&table, "window.backdrop"), Some(&toml::Value::String("acrylic".into())));
    assert_eq!(override_value(&table, "window.border"), Some(&toml::Value::String("line".into())));
    assert_eq!(override_value(&table, "window.ground.image"), Some(&toml::Value::String("images/starfield.png".into())), "ground image exported relative");
    assert_eq!(override_value(&table, "window.ground.fit"), Some(&toml::Value::String("contain".into())));
    assert_eq!(override_value(&table, "window.ground.align"), Some(&toml::Value::String("bottom-right".into())));
    assert_eq!(override_value(&table, "window.ground.gradient.angle"), Some(&toml::Value::Float(90.0)));
    assert_eq!(override_value(&table, "icon.stroke"), Some(&toml::Value::Float(2.0)));
    assert_eq!(override_value(&table, "icon.set"), Some(&toml::Value::String("custom".into())));
    assert_eq!(override_value(&table, "motion.shimmer.cycle"), Some(&toml::Value::Integer(900)));
    assert_eq!(override_value(&table, "motion.frame"), Some(&toml::Value::Integer(60)));
    let xid = export_theme(dir.path(), "Tbl Export", &set).unwrap();
    let xfolder = dir.path().join(&xid);
    assert!(xfolder.join("images").join("starfield.png").is_file());
    assert!(xfolder.join("icons").join("check.svg").is_file());
    let (again, errors) = resolve(&appearance(&xid, ""), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_equivalent_tokens(&again, &set);
}
