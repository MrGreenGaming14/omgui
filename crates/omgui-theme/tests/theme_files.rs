use omgui_theme::*;
use omgui_theme::model::{Color, Font, Shadow};
use omgui_settings::app::{Appearance, ThemeRef};
use omgui_util::fs::canonicalize;
use std::fs;
use std::path::Path;

fn appearance(theme: &str, overrides: &str) -> Appearance { Appearance { theme: ThemeRef(theme.into()), overrides: toml::from_str(overrides).unwrap() } }

fn scan(dir: &Path) -> ThemeCatalog {
    let (catalog, notices) = ThemeCatalog::scan(dir);
    assert!(notices.is_empty(), "{notices:?}");
    catalog
}

fn assert_diagnostics(errors: &[omgui_util::error::Error], keys: &[&str]) {
    assert_eq!(errors.len(), keys.len(), "{errors:?}");
    for key in keys {
        assert!(errors.iter().any(|err| err.msg.contains(key)), "missing diagnostic for {key}: {errors:?}");
    }
}

#[test]
fn builtins_meet_wcag_aa() {
    use ColorRole::*;
    use omgui_theme::contrast::{luminance, over, ratio};

    let rgba = |c: Color| [c.r, c.g, c.b, c.a];
    for v in Variant::ALL {
        let t = builtin_tokens(*v);
        for (fg, bg, under, minimum) in [
            (Text, Ground, Ground, 4.5), (Text2, Ground, Ground, 4.5), (Text3, Ground, Ground, 4.5),
            (Warn, Ground, Ground, 4.5), (Text3, Side, Ground, 4.5), (Text3, Card, Ground, 4.5),
            (OnAccent, Accent, Ground, 4.5), (Text, Selected, Ground, 4.5), (Info, Ground, Ground, 4.5),
            (OnDangerFill, DangerFill, Card, 4.5), (OnWarnFill, WarnFill, Card, 4.5),
            (Focus, Ground, Ground, 3.0), (Focus, Side, Ground, 3.0), (Focus, Card, Ground, 3.0),
        ] {
            let Color { r, g, b, .. } = t.color(under);
            let backdrop = over(rgba(t.color(bg)), [r, g, b]);
            let actual = ratio(luminance(over(rgba(t.color(fg)), backdrop)), luminance(backdrop));
            assert!(actual >= minimum, "{v}: {fg} on {bg} has contrast {actual}, needs {minimum}");
        }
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
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", overrides), Variant::Dark);
    assert_eq!(t.color(ColorRole::Accent), Color::from_rgba8(255, 0, 0, 128.0 / 255.0));
    assert_eq!((t.color(ColorRole::Line), t.color(ColorRole::Hover), t.space(SpaceRole::M)), (t.color(ColorRole::Text2), t.color(ColorRole::Accent).scale_alpha(0.5), 20.0));
    let ghost = t.look(key("button", "ghost"), StyleState::Hover);
    assert_eq!((ghost.bg, ghost.border.radius), (Some(t.color(ColorRole::Danger).scale_alpha(0.35)), t.radius(RadiusRole::Pill)));
    assert_diagnostics(&errors, &["color.nope", "layout.nav", "flag"]);
    let pressed = t.look(key("button", "ghost"), StyleState::Pressed);
    assert_eq!(pressed.bg, ghost.bg, "pressed falls back to the hover recipe");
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
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", overrides), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(t.text(TextRole::Body), 21.0);
    assert_eq!(t.text_base(TextRole::Body), 14.0);
    assert_eq!(font_name(t.font(TextRole::Body)), Some("Inter"));
    assert_eq!(font_name(t.font(TextRole::Title)), Some("Georgia"));
    assert_eq!(t.font(TextRole::Mono), &Font::MONOSPACE);
    assert_eq!(t.space(SpaceRole::M), 20.0);
    assert_eq!(t.space_base(SpaceRole::M), 10.0);
    assert_eq!(t.line_height, 1.6);
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", "scale.text = 9\nline.height = 9"), Variant::Dark);
    assert_diagnostics(&errors, &["scale.text", "line.height"]);
    assert_eq!(t.text(TextRole::Body), 14.0);
    assert_eq!((t.text_scale, t.line_height), (1.0, DEFAULT_LINE_HEIGHT));
}

fn write_theme(dir: &Path, id: &str, body: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join(format!("{id}.toml")), body).unwrap();
}

#[test]
fn catalog_resolves_named_system_and_user_themes() {
    let dir = tempfile::tempdir().unwrap();
    write_theme(dir.path(), "solarized", "name = \"Solarized\"\nbase = \"light\"\ncolor.accent = \"#ff0000\"\nlayout.todos.height = 96\n");
    let catalog = scan(dir.path());
    for (theme, preferred, want, diagnostics) in [
        ("light", Variant::Dark, Variant::Light, &[][..]),
        ("system", Variant::Light, Variant::Light, &[][..]),
        ("neon", Variant::Dark, Variant::Dark, &["neon"][..]),
    ] {
        let (set, errors) = catalog.resolve(&appearance(theme, ""), preferred);
        assert_eq!(set.variant, want, "{theme}");
        assert_diagnostics(&errors, diagnostics);
    }
    assert!(catalog.theme_choices().iter().any(|(id, name)| id == "solarized" && name == "Solarized"));
    let (t, errors) = catalog.resolve(&appearance("solarized", ""), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(t.variant, Variant::Light);
    assert_eq!(t.color(ColorRole::Accent), Color::from_rgb8(255, 0, 0));
    assert_eq!(t.layout(LayoutRole::TodosHeight), 96.0);
    let (t, errors) = catalog.resolve(&appearance("solarized", r##"color.accent = "#00ff00"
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
    let (catalog, notices) = ThemeCatalog::scan(dir.path());
    assert!(notices.iter().any(|n| n.contains("My Theme")), "{notices:?}");
    assert_eq!(catalog.user_themes().iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["ok"]);
}

#[test]
fn theme_slugs_account_for_flat_folder_and_builtin_names() {
    let dir = tempfile::tempdir().unwrap();
    write_theme(dir.path(), "cool-theme", "base = 'dark'");
    folder_theme(dir.path(), "cool-theme", "base = 'light'");
    folder_theme(dir.path(), "cool-theme-2", "base = 'light'");
    let (catalog, notices) = ThemeCatalog::scan(dir.path());
    assert!(notices.iter().any(|n| n.contains("cool-theme") && n.contains("folder")), "{notices:?}");
    let twin = catalog.user_themes().iter().find(|t| t.id == "cool-theme").unwrap();
    assert_eq!(twin.base, Variant::Dark, "the flat file wins over a same-id folder");

    let a = appearance("dark", "");
    for (name, expected) in [("Cool Theme", "cool-theme-3"), ("Dark", "dark-2")] {
        let (id, after) = catalog.save_as_theme(dir.path(), name, &a, Variant::Dark, false, false).unwrap();
        assert_eq!((id.as_str(), after.theme.as_str()), (expected, expected));
        assert!(dir.path().join(format!("{expected}.toml")).is_file());
    }
}

fn key(component: &'static str, part: &'static str) -> StyleKey { StyleKey { component, part } }

#[test]
fn activity_bar_inherits_existing_recipes_but_can_be_styled_independently() {
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", r#"
        style.container.side.base.bg = "accent"
        style.button.row.hover.bg = "warn"
        style.button.activity.selected.bg = "ok"
        layout.activity.width = 96
    "#), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(t.layout(LayoutRole::ActivityWidth), 96.0);
    assert_eq!(t.look(key("container", "activity"), StyleState::Base).bg, Some(t.color(ColorRole::Accent)));
    assert_eq!(t.look(key("button", "activity"), StyleState::Hover).bg, Some(t.color(ColorRole::Warn)));
    assert_eq!(t.look(key("button", "activity"), StyleState::Selected).bg, Some(t.color(ColorRole::Ok)));
    assert_ne!(t.look(key("button", "row"), StyleState::Selected).bg, Some(t.color(ColorRole::Ok)));
}

#[test]
fn new_recipe_keys_parse_and_apply() {
    let overrides = r##"
        scale.space = 2
        style.input.field.focused.border = "danger"
        style.pick.field.hover.bg = "#123456"
        style.check.box.selected.bg = "#654321"
        style.slider.rail.base.fg = "warn"
        style.slider.handle.base.bg = "#ff0000"
        style.scrollbar.scroller.hover.bg = "accent"
        style.meter.track.base.bg = "#432156"
        style.meter.fill.base.bg = "#214365"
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
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", overrides), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    let c = |r| t.color(r);
    assert_eq!(t.look(key("input", "field"), StyleState::Focused).border.color, c(ColorRole::Danger));
    for (component, part, state, bg) in [
        ("pick", "field", StyleState::Hover, Color::from_rgb8(0x12, 0x34, 0x56)),
        ("check", "box", StyleState::Selected, Color::from_rgb8(0x65, 0x43, 0x21)),
        ("slider", "handle", StyleState::Base, Color::from_rgb8(255, 0, 0)),
        ("scrollbar", "scroller", StyleState::Hover, c(ColorRole::Accent)),
        ("meter", "track", StyleState::Base, Color::from_rgb8(0x43, 0x21, 0x56)),
        ("meter", "fill", StyleState::Base, Color::from_rgb8(0x21, 0x43, 0x65)),
    ] {
        assert_eq!(t.look(key(component, part), state).bg, Some(bg), "{component}.{part}.{state:?}");
    }
    assert_eq!(t.look(key("slider", "rail"), StyleState::Base).fg, Some(c(ColorRole::Warn)));
    assert_eq!(t.look(key("meter", "warn"), StyleState::Base).border.radius, t.radius(RadiusRole::Pill));
    assert_eq!(t.look(key("meter", "danger"), StyleState::Base).bg, Some(c(ColorRole::Danger).scale_alpha(0.5)));
    let popup = t.look(key("container", "popup"), StyleState::Base);
    let builtin_popup = builtin_tokens(Variant::Dark).look(key("container", "popup"), StyleState::Base);
    assert_eq!(popup.shadow, Shadow { blur_radius: 8.0, color: c(ColorRole::Shadow), ..builtin_popup.shadow });
    let primary = t.look(key("button", "primary"), StyleState::Base);
    assert_eq!(primary.border.color, c(ColorRole::Accent));
    assert_eq!(primary.border.width, 2.0);
    assert_eq!(primary.shadow, Shadow { color: c(ColorRole::Shadow), x: -2.0, y: 3.0, blur_radius: 6.5 });
    assert_eq!((primary.padding_x, primary.padding_y), (Some(20.0), Some(8.0)), "padding scales with scale.space");
    let hovered = t.look(key("button", "primary"), StyleState::Hover);
    assert_eq!((hovered.border.width, hovered.padding_x), (2.0, Some(20.0)), "states inherit new fields from base");
    let bad = r##"
        style.button.primary.base.border_width = -1
        style.button.primary.base.padding_x = "wide"
        style.button.primary.base.margin = 3
        style.nope.field.base.bg = "accent"
        style.input.field.focused.radius = "huge"
        style.button.primary.base.bg = "#654321"
    "##;
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", bad), Variant::Dark);
    assert_diagnostics(&errors, &["style.button.primary.base.border_width", "style.button.primary.base.padding_x",
        "style.button.primary.base.margin", "style.nope.field.base.bg", "style.input.field.focused.radius"]);
    let primary = t.look(key("button", "primary"), StyleState::Base);
    let base = builtin_tokens(Variant::Dark).look(key("button", "primary"), StyleState::Base);
    assert_eq!((primary.border.width, primary.padding_x, primary.bg), (base.border.width, base.padding_x, Some(Color::from_rgb8(0x65, 0x43, 0x21))));
}

#[test]
fn syntax_roles_follow_terminal_colours_until_set() {
    use ColorRole as C;
    let t = builtin_tokens(Variant::Dark);
    assert_ne!(t.color(C::SyntaxVariable), t.color(C::Term1), "Neutral variables are not terminal red");
    assert_ne!(t.color(C::SyntaxNumber), t.color(C::Warn), "Neutral numbers are not status yellow");
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", r##"color."term.5" = "#010203""##), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(t.color(C::SyntaxKeyword), Color::from_rgb8(1, 2, 3), "unset syntax roles track their terminal colour");
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", r##"color."term.5" = "#010203"
        color."syntax.keyword" = "#ff0000""##), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(t.color(C::SyntaxKeyword), Color::from_rgb8(255, 0, 0));
    assert_eq!(t.color(C::SyntaxString), builtin_tokens(Variant::Dark).color(C::SyntaxString));
    assert_eq!(t.color(C::SyntaxFunction), builtin_tokens(Variant::Dark).color(C::SyntaxFunction));
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", r##"color."syntax.number" = "#010203""##), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(t.color(C::SyntaxNumber), Color::from_rgb8(1, 2, 3));
    assert_eq!(t.color(C::SyntaxConstant), builtin_tokens(Variant::Dark).color(C::SyntaxConstant));
}

#[test]
fn line_roles_apply_within_range() {
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", "line.prose = 2.0\nline.code = 1.2"), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!((t.line(LineRole::Prose), t.line(LineRole::Code), t.line(LineRole::Terminal)), (2.0, 1.2, 1.25));
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", "line.prose = 9\nline.gap = 1.0\nline.terminal = \"tall\""), Variant::Dark);
    assert_eq!(errors.len(), 3, "{errors:?}");
    assert_eq!(t.lines, builtin_tokens(Variant::Dark).lines);
}

#[test]
fn font_tables_set_weight_style_and_stretch() {
    use omgui_theme::model::font::{Stretch, Style, Weight};
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", "[font.heading]\nfamily = \"Georgia\"\nweight = \"semibold\"\nstyle = \"italic\"\n"), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(t.font(TextRole::Heading), &Font { weight: Weight::Semibold, style: Style::Italic, ..Font::with_name("Georgia") });
    assert_eq!(font_name(t.font(TextRole::Heading)), Some("Georgia"));
    assert_eq!(t.font(TextRole::Body), &DEFAULT_FONT);
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", "font.body.weight = \"heavy\"\nfont.title.weight = 1000\nfont.label.style = \"slanted\"\nfont.caption.stretch = \"wide\"\nfont.body.size = 3\nfont.nope = \"Inter\""), Variant::Dark);
    assert_eq!(errors.len(), 6, "{errors:?}");
    assert_eq!(t.text, builtin_tokens(Variant::Dark).text);
    let overrides = "[font.ui]\nfamily = \"Inter\"\nweight = 700\nstretch = \"condensed\"\n[font.title]\nfamily = \"Georgia\"\n";
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", overrides), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    for role in [TextRole::Heading, TextRole::Body, TextRole::Label, TextRole::Caption] {
        assert_eq!(t.font(role), &Font { weight: Weight::Bold, stretch: Stretch::Condensed, ..Font::with_name("Inter") }, "{role}");
    }
    assert_eq!(t.font(TextRole::Title), &Font { weight: Weight::Bold, stretch: Stretch::Condensed, ..Font::with_name("Georgia") }, "role keys apply after font.ui");
    assert_eq!(t.font(TextRole::Mono), &Font::MONOSPACE);
}
#[test]
fn line_height_role_spellings_apply() {
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", r##"[line]
height = 1.3
"height.prose" = 1.8
terminal = 1.3
"##), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!((t.line_height, t.line(LineRole::Prose), t.line(LineRole::Terminal)), (1.3, 1.8, 1.3));
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", r##"line.height.code = 1.1
line.prose = 1.9
"##), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!((t.line_height, t.line(LineRole::Code), t.line(LineRole::Prose)), (DEFAULT_LINE_HEIGHT, 1.1, 1.9));
}

#[test]
fn editor_recipe_overrides_input_fieldwise() {
    let t = builtin_tokens(Variant::Dark);
    assert_eq!(t.look(key("editor", "field"), StyleState::Base), t.look(key("input", "field"), StyleState::Base));
    assert_eq!(t.look(key("editor", "field"), StyleState::Focused), t.look(key("input", "field"), StyleState::Focused));
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", r##"
        style.input.field.base.bg = "raised"
        style.editor.field.focused.bg = "card"
        style.editor.base.radius = "pill"
    "##), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    let base = t.look(key("editor", "field"), StyleState::Base);
    assert_eq!(base.bg, Some(t.color(ColorRole::Raised)));
    assert_eq!(base.border.radius, t.radius(RadiusRole::Pill));
    let focused = t.look(key("editor", "field"), StyleState::Focused);
    assert_eq!(focused.bg, Some(t.color(ColorRole::Card)));
    assert_eq!(focused.border.color, t.color(ColorRole::Focus), "unset fields inherit the effective input recipe");
    assert_eq!(focused.border.radius, t.radius(RadiusRole::Pill));
    let input = t.look(key("input", "field"), StyleState::Focused);
    assert_eq!(input.bg, Some(t.color(ColorRole::Raised)), "editor overrides must not change the input");
    assert_eq!(input.border.radius, t.radius(RadiusRole::Row));
    assert_eq!(t.look(key("editor", "field"), StyleState::Hover).border.color, t.color(ColorRole::ControlBorder), "default hover falls back to the editor base, not the input recipe's hover border");
}

#[test]
fn recipe_shorthand_single_part_component() {
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", r##"
        style.input.base.bg = "raised"
        style.check.base.border = "accent"
        style.editor.base.bg = "hover"
        style.button.base.bg = "card"
    "##), Variant::Dark);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(t.look(key("input", "field"), StyleState::Base).bg, Some(t.color(ColorRole::Raised)));
    assert_eq!(t.look(key("check", "box"), StyleState::Base).border.color, t.color(ColorRole::Accent));
    assert_eq!(t.look(key("editor", "field"), StyleState::Base).bg, Some(t.color(ColorRole::Hover)), "shorthand resolves to the component's field part");
    assert_eq!(t.look(key("button", "primary"), StyleState::Base), builtin_tokens(Variant::Dark).look(key("button", "primary"), StyleState::Base));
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
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", overrides), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    // Full cascade: editor.bare -> editor.field -> input.field.
    assert_eq!(t.look(key("editor", "bare"), StyleState::Base).bg, Some(Color::from_rgb8(0x20, 0x20, 0x20)));
    assert_eq!(t.look(key("editor", "bare"), StyleState::Focused).bg, Some(Color::from_rgb8(0x20, 0x20, 0x20)), "focused inherits the bare base bg");
    assert_eq!(t.look(key("editor", "bare"), StyleState::Focused).border.color, t.color(ColorRole::Danger), "editor.field focused overrides inherit down");
    assert_eq!(t.look(key("editor", "bare"), StyleState::Base).border.radius, t.radius(RadiusRole::Card), "input.field base changes inherit down");
    assert_eq!(t.look(key("input", "bare"), StyleState::Base).bg, Some(Color::from_rgb8(0x10, 0x10, 0x10)));
    let palette = t.look(key("input", "bare"), StyleState::Hover);
    assert_eq!(palette.bg, Some(Color::from_rgb8(0x10, 0x10, 0x10)));
    assert_eq!(palette.border.color, t.color(ColorRole::Warn), "unset hover fields inherit from the regular input");
}
#[test]
fn field_alias_forms_apply() {
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", r##"
        style.input.field.base."border.width" = 3
        style.button.primary.base.padding = 9
    "##), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(t.look(key("input", "field"), StyleState::Base).border.width, 3.0, "`border.width` aliases `border_width`");
    let primary = t.look(key("button", "primary"), StyleState::Base);
    assert_eq!((primary.padding_x, primary.padding_y), (Some(9.0), Some(9.0)), "single `padding` sets both axes");
    let (_, errors) = ThemeCatalog::default().resolve(&appearance("dark", r##"style.button.primary.base.padding = "wide""##), Variant::Dark);
    assert_eq!(errors.len(), 1, "{errors:?}");
}
#[test]
fn save_moves_look_without_changing_layer_precedence_and_optionally_moves_sizing() {
    let dir = tempfile::tempdir().unwrap();
    write_theme(dir.path(), "source", r##"
        base = "dark"
        color.accent = "ok@0.5"
        color."line.strong" = "#010203"
        style.input.field.base.bg = "side"
        text.body = 17
        scale.text = 1.2
        [font.title]
        family = "Georgia"
        weight = "bold"
    "##);
    let catalog = scan(dir.path());
    let before = appearance("source", r##"
        "color.line.strong" = "#008800"
        color.ok = "#00ff00"
        radius.card = 20
        alpha.disabled = 0.2
        style.input.base.bg = "card"
        text.body = 20
        space.m = 10
        layout."nav.width" = 300
        line.height = 1.4
        line.prose = 1.8
        font.ui = "Inter"
        [font.heading]
        weight = "bold"
    "##);
    let (expected, errors) = catalog.resolve(&before, Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(expected.color(ColorRole::Accent), builtin_tokens(Variant::Dark).color(ColorRole::Ok).scale_alpha(0.5));
    let copies = [(false, "Look Only"), (true, "With Sizing")].map(|(sizing, name)| {
        let (id, after) = catalog.save_as_theme(dir.path(), name, &before, Variant::Dark, sizing, false).unwrap();
        (sizing, id, after)
    });
    let catalog = scan(dir.path());
    for (sizing, id, after) in copies {
        let saved: toml::Table = fs::read_to_string(dir.path().join(format!("{id}.toml"))).unwrap().parse().unwrap();
        assert_eq!(after.theme.as_str(), id);
        assert_eq!(override_value(&saved, "color.line.strong").and_then(toml::Value::as_str), Some("#008800"));
        assert_eq!(override_value(&saved, "text.body").and_then(toml::Value::as_integer), Some(if sizing { 20 } else { 17 }));
        assert_eq!(override_value(&saved, "font.title.family").and_then(toml::Value::as_str), Some(if sizing { "Inter" } else { "Georgia" }));
        assert_eq!(override_value(&saved, "font.ui"), None);
        assert_eq!(catalog.theme_value(&id, "space.m"), sizing.then_some(toml::Value::Integer(10)));
        assert_eq!(catalog.theme_value(&id, "space.l"), None, "save remains sparse");
        let retained: toml::Table = if sizing { toml::Table::new() } else {
            before.overrides.iter().filter(|(k, _)| ["text", "space", "layout", "line", "font"].contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone())).collect()
        };
        assert_eq!(after.overrides, retained, "{id}");
        let (actual, errors) = catalog.resolve(&after, Variant::Dark);
        assert!(errors.is_empty(), "{id}: {errors:?}");
        assert_eq!(actual, expected, "{id}");
    }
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
fn export_table_preserves_resolved_colors_and_semantic_paints() {
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", RICH), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    let first = t.export_table();
    assert_eq!(first["color"]["line.strong"], toml::Value::String(hex_string(t.color(ColorRole::LineStrong))));
    assert_eq!(first["color"]["syntax.string"], toml::Value::String(hex_string(t.color(ColorRole::SyntaxString))));
    assert_eq!(first["color"]["hover"].as_array().unwrap()[3].as_float(), Some(0.5), "resolved color keeps fractional alpha");
    assert_eq!(override_value(&first, "font.body").and_then(toml::Value::as_str), Some("Figtree"));
    assert_eq!(override_value(&first, "font.heading.weight"), Some(&toml::Value::String("semibold".into())));
    assert_eq!(override_value(&first, "style.button.ghost.hover.bg"), Some(&toml::Value::String("danger@tint".into())));
    assert_eq!(override_value(&first, "style.meter.fill.base.bg"), Some(&toml::Value::String("ok@0.5".into())));
    assert_eq!(override_value(&first, "alpha.tint"), Some(&toml::Value::Float(0.3)));
    let mut again = builtin_tokens(Variant::Dark).as_ref().clone();
    let errors = again.apply_table(&first);
    assert!(errors.is_empty(), "{errors:?}");
    assert_equivalent_tokens(&again, &t);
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
    let (catalog, notices) = ThemeCatalog::scan(dir.path());
    assert!(notices.is_empty(), "{notices:?}");
    let want = vec![std::path::absolute(folder.join("fonts").join("A.TTF")).unwrap(), std::path::absolute(folder.join("fonts").join("b.otf")).unwrap()];
    let space = catalog.user_themes().iter().find(|t| t.id == "space").expect("folder theme scanned");
    assert_eq!((space.name.as_str(), space.base, &space.fonts), ("Space", Variant::Dark, &want));
    assert_eq!(catalog.user_themes().len(), 1, "folders without theme.toml are ignored");
    assert_eq!(catalog.theme_font_files(), want);
    assert_eq!(catalog.theme_value("space", "color.accent"), Some(toml::Value::String("#ff0000".into())));
    let (t, errors) = catalog.resolve(&appearance("space", ""), Variant::Light);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!((t.variant, t.color(ColorRole::Accent)), (Variant::Dark, Color::from_rgb8(255, 0, 0)));
    assert_eq!(font_name(t.font(TextRole::Body)), Some("Space Grotesk"));
    delete_theme(dir.path(), "space").unwrap();
    assert!(!folder.exists());
    let catalog = scan(dir.path());
    assert!(!catalog.user_themes().iter().any(|t| t.id == "space"));
    assert!(delete_theme(dir.path(), "../escape").is_err());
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
    assert!(a.fonts.iter().map(|p| p.file_name()).eq(b.fonts.iter().map(|p| p.file_name())),
        "font assets: {:?} vs {:?}", a.fonts, b.fonts);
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
    let catalog = scan(dir.path());
    let (t, errors) = catalog.resolve(&appearance("alias", ""), Variant::Dark);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].to_string().contains("min_contrast"), "{errors:?}");
    let g = t.active_ground().expect("ground active");
    assert_eq!(g.image, Some(canonicalize(folder.join("images").join("other.png")).unwrap()), "canonical window.ground.image wins");
    assert_eq!(g.fit, GroundFit::Contain, "canonical window.ground.fit applies");
    assert_eq!(g.opacity, 0.5, "alias-only key combines");
    assert_eq!(g.min_contrast, 4.5, "bad alias key skipped, default kept");
}

#[test]
fn folder_theme_parses_and_copies_window_assets_when_saved_or_exported() {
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
        kind = "stars"
        color = "text@0.08"
        spacing = 32
        size = 2.0
        seed = 7
        [icon]
        stroke = 1.5
        scale = 1.1
        set = "custom"
        [motion]
        shimmer.cycle = 900
        shimmer.band = 5.0
        spinner.turns = 3.0
        frame = 60
    "##);
    let assets = [
        ("images/starfield.png", &b"img"[..]),
        ("icons/check.svg", &b"<svg/>"[..]),
        ("fonts/Code.ttf", &b"font"[..]),
    ];
    for (path, bytes) in assets {
        let path = folder.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    let catalog = scan(dir.path());
    let before = appearance("rich", "");
    let (t, errors) = catalog.resolve(&before, Variant::Dark);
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
    assert_eq!(grad.stops, [
        (Paint::Literal(Color::BLACK), 0.0),
        (Paint::Literal(Color::from_rgba8(10, 15, 42, 0.6)), 0.5),
        (Paint::Literal(Color::from_rgb8(26, 11, 46)), 1.0),
    ]);
    let pat = g.pattern.as_ref().expect("pattern");
    assert_eq!(pat.kind, PatternKind::Stars);
    assert_eq!(pat.color, Paint::Scaled(ColorRole::Text, 0.08));
    assert_eq!((pat.spacing, pat.size, pat.seed), (32.0, 2.0, 7));
    assert_eq!(t.icon.stroke, Some(1.5));
    assert_eq!(t.icon.scale, 1.1);
    assert_eq!(t.icon.dir, Some(folder.join("icons")));
    assert_eq!((t.motion.shimmer_cycle_ms, t.motion.shimmer_band, t.motion.spinner_turns, t.motion.frame_ms), (900, 5.0, 3.0, 60));
    assert_eq!(t.color(ColorRole::ShimmerBase), t.color(ColorRole::Text2));
    assert_eq!(t.color(ColorRole::ShimmerPeak), t.color(ColorRole::Accent));
    assert_eq!(t.color(ColorRole::ShimmerMid), t.color(ColorRole::Accent).scale_alpha(t.alpha(AlphaRole::Muted)));
    assert_eq!(t.color(ColorRole::Loader), t.color(ColorRole::Accent));
    assert_eq!(t.color(ColorRole::Done), t.color(ColorRole::Ok));
    let (lucide, errors) = catalog.resolve(&appearance("rich", "icon.set = 'lucide'"), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(lucide.icon.dir.is_none(), "explicit Lucide disables inherited custom icons");

    let exported = export_theme(dir.path(), "Rich Export", &t).unwrap();
    let (saved, after) = catalog.save_as_theme(dir.path(), "Rich Copy", &before, Variant::Dark, false, false).unwrap();
    let catalog = scan(dir.path());
    for (id, selection) in [(&exported, appearance(&exported, "")), (&saved, after)] {
        let copied = dir.path().join(id);
        for (path, bytes) in assets {
            assert_eq!(fs::read(copied.join(path)).unwrap(), bytes, "{id}: {path}");
        }
        let doc: toml::Table = fs::read_to_string(copied.join("theme.toml")).unwrap().parse().unwrap();
        for (key, expected) in [("base", "dark"), ("window.ground.image", "images/starfield.png"), ("icon.set", "custom")] {
            assert_eq!(override_value(&doc, key).and_then(toml::Value::as_str), Some(expected), "{id}: {key}");
        }
        let (resolved, errors) = catalog.resolve(&selection, Variant::Light);
        assert!(errors.is_empty(), "{id}: {errors:?}");
        assert_equivalent_tokens(&resolved, &t);
        assert_eq!(resolved.active_ground().unwrap().image, Some(canonicalize(copied.join("images/starfield.png")).unwrap()));
        assert_eq!(resolved.icon.dir, Some(std::path::absolute(copied.join("icons")).unwrap()));
        assert_eq!(resolved.fonts, [std::path::absolute(copied.join("fonts/Code.ttf")).unwrap()]);
    }

    let overridden = appearance("rich", r##"color.accent = "#00ff00""##);
    let (id, after) = catalog.save_as_theme(dir.path(), "Rich Extend", &overridden, Variant::Dark, false, true).unwrap();
    let doc: toml::Table = fs::read_to_string(dir.path().join(format!("{id}.toml"))).unwrap().parse().unwrap();
    assert_eq!(doc["extends"].as_str(), Some("rich"));
    assert_eq!(override_value(&doc, "color.accent").and_then(toml::Value::as_str), Some("#00ff00"));
    assert_eq!(override_value(&doc, "window.ground.image"), None, "extend moves only overrides");
    let (inherited, errors) = scan(dir.path()).resolve(&after, Variant::Light);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(inherited.color(ColorRole::Accent), Color::from_rgb8(0, 255, 0));
    assert_eq!((inherited.ground, inherited.icon, inherited.fonts), (t.ground, t.icon, t.fonts));

    let (id, _) = catalog.save_as_theme(dir.path(), "Dark Extend", &appearance("dark", ""), Variant::Dark, false, true).unwrap();
    let doc: toml::Table = fs::read_to_string(dir.path().join(format!("{id}.toml"))).unwrap().parse().unwrap();
    assert!(!doc.contains_key("extends"), "{doc:?}");
}

#[test]
fn bad_new_values_report_each_and_skip() {
    let overrides = r##"
        window.opacity = 2.0
        window.backdrop = "glass"
        window.border = "line"
        window.caption.bg = 3
        window.plain = "yes"
        window.ground.align = "sideways"
        window.ground.opacity = 9
        window.ground.gradient.stops = ["#000"]
        window.ground.pattern.size = 0
        window.ground.pattern.seed = 1.5
        icon.stroke = true
        icon.scale = 9
        icon.set = "bogus"
        motion.shimmer.cycle = 50
        motion.shimmer.band = 0.1
        motion.spinner.turns = 9
        motion.frame = 10
    "##;
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", overrides), Variant::Dark);
    assert_diagnostics(&errors, &["window.opacity", "window.backdrop", "window.caption.bg", "window.plain",
        "window.ground.align", "window.ground.opacity", "window.ground.gradient.stops", "window.ground.pattern.size",
        "window.ground.pattern.seed", "icon.stroke", "icon.scale", "icon.set", "motion.shimmer.cycle",
        "motion.shimmer.band", "motion.spinner.turns", "motion.frame"]);
    assert!(t.ground.is_none(), "all ground keys bad -> no ground");
    assert_eq!(t.window, WindowSpec { border: ChromePaint::Paint(Paint::Role(ColorRole::Line)), ..WindowSpec::default() });
    assert_eq!(t.icon, IconSpec::default());
    assert_eq!(t.motion, MotionSpec::default());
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
    let catalog = scan(dir.path());
    let (child_set, errors) = catalog.resolve(&appearance("child", ""), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    let (parent_set, errors) = catalog.resolve(&appearance("parent", ""), Variant::Light);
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
    let mut declarations = Vec::new();
    catalog.resolve_traced(&appearance("child", ""), Variant::Dark, |_, layer, key| {
        if key == "color.accent" { declarations.push(layer.unwrap().id.clone()); }
    });
    assert_eq!(declarations, ["parent", "child"]);
    assert_eq!(catalog.theme_children("parent"), ["child"]);
    assert_eq!(catalog.theme_chain("parent"), [catalog.theme_chain("child")[0]]);
}

#[test]
fn extends_cycles_notice_once_and_skip_all() {
    let dir = tempfile::tempdir().unwrap();
    for (id, parent) in [("self", "self"), ("a", "b"), ("b", "c"), ("c", "a")] {
        write_theme(dir.path(), id, &format!("extends = '{parent}'\n"));
    }
    let (catalog, notices) = ThemeCatalog::scan(dir.path());
    assert_eq!(notices.len(), 2, "{notices:?}");
    assert!(notices.iter().any(|n| n.contains("cycle") && n.contains("self")), "{notices:?}");
    assert!(notices.iter().any(|n| n.contains("cycle") && ["a", "b", "c"].iter().all(|id| n.split_whitespace().any(|part| part == *id))), "{notices:?}");
    assert!(catalog.user_themes().is_empty(), "{notices:?}");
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
    let (catalog, notices) = ThemeCatalog::scan(dir.path());
    assert!(notices.iter().any(|n| n.contains("orphan") && n.contains("ghost")), "{notices:?}");
    assert!(notices.iter().any(|n| n.contains("deep9") && n.contains("8")), "{notices:?}");
    assert!(notices.iter().any(|n| n.contains("reserved") && n.contains("dark")), "{notices:?}");
    assert!(notices.iter().any(|n| n.contains("both")), "{notices:?}");
    assert!(catalog.user_themes().iter().any(|t| t.id == "deep8"), "depth 8 chain is allowed");
    assert!(!catalog.user_themes().iter().any(|t| t.id == "deep9"), "depth 9 chain refused");
    assert!(!catalog.user_themes().iter().any(|t| t.id == "orphan"));
    assert!(!catalog.user_themes().iter().any(|t| t.id == "reserved"));
    assert!(!catalog.user_themes().iter().any(|t| t.id == "both"));
}

#[test]
fn ground_image_paths_escape_refused() {
    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("outside.png");
    fs::write(&outside, b"img").unwrap();
    let abs = std::path::absolute(&outside).unwrap();
    let cases = [
        ("dotdot", "../outside.png", "expected a path under images/"),
        ("abs", abs.to_str().unwrap(), "expected a path under images/"),
        ("dotdot-nested", "images/../../outside.png", "only normal path components"),
        ("missing", "images/nope.png", "not found in the theme folder"),
    ];
    for (id, rel, _) in cases {
        let folder = folder_theme(dir.path(), id, &format!("base = 'dark'\nwindow.ground.image = '{rel}'\n"));
        fs::create_dir(folder.join("images")).unwrap();
    }
    let catalog = scan(dir.path());
    for (id, _, reason) in cases {
        let (t, errors) = catalog.resolve(&appearance(id, ""), Variant::Dark);
        assert_diagnostics(&errors, &["window.ground.image"]);
        assert!(errors[0].msg.contains(reason), "{id}: {errors:?}");
        assert!(t.ground.is_none(), "{id}: {errors:?}");
    }
}

#[test]
fn container_ground_transparent_only_while_ground_active() {
    let catalog = ThemeCatalog::default();
    let (default, errors) = catalog.resolve(&appearance("dark", ""), Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(default.active_ground().is_none());
    let ground_bg = |t: &TokenSet| t.look(key("container", "ground"), StyleState::Base).bg;
    assert_eq!(ground_bg(&default), Some(default.color(ColorRole::Ground)));
    assert_eq!((default.window_opacity(), default.window_backdrop()), (1.0, Backdrop::None));
    assert_eq!(default.chrome(ChromePaint::System), None);
    assert_eq!(default.chrome(ChromePaint::Paint(Paint::Role(ColorRole::Accent))), Some(default.color(ColorRole::Accent)));

    let ground = "window.opacity = 0.8\nwindow.backdrop = 'acrylic'\nwindow.ground.fit = 'contain'\n";
    for (extra, active, opacity, backdrop, role) in [
        ("", true, 0.8, Backdrop::Acrylic, None),
        ("style.container.ground.base.bg = 'card'", true, 0.8, Backdrop::Acrylic, Some(ColorRole::Card)),
        ("window.plain = true", false, 1.0, Backdrop::None, Some(ColorRole::Ground)),
    ] {
        let (t, errors) = catalog.resolve(&appearance("dark", &format!("{ground}{extra}")), Variant::Dark);
        assert!(errors.is_empty(), "{extra}: {errors:?}");
        assert_eq!((t.active_ground().is_some(), t.window_opacity(), t.window_backdrop()), (active, opacity, backdrop), "{extra}");
        assert_eq!(ground_bg(&t), role.map(|r| t.color(r)), "{extra}");
    }
}

#[test]
fn profile_ground_image_and_custom_icons_need_folder_themes() {
    let (t, errors) = ThemeCatalog::default().resolve(&appearance("dark", "window.ground.image = \"images/x.png\"\nicon.set = \"custom\"\n"), Variant::Dark);
    assert_diagnostics(&errors, &["window.ground.image", "icon.set"]);
    assert!(errors.iter().all(|err| err.msg.contains("needs a folder theme")), "{errors:?}");
    assert!(t.ground.is_none() && t.icon.dir.is_none());
}

