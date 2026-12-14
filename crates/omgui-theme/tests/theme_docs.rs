use omgui_settings::app::{Appearance, ThemeRef};
use omgui_theme::{builtin_tokens, LineRole, StyleState, ThemeCatalog, Variant};
use std::collections::BTreeSet;

const GUIDE: &str = include_str!("../../../docs/themes.md");

#[test]
fn handbook_lists_exported_keys_and_recipes() {
    let index = GUIDE.split_once("\n## All keys").unwrap().1.split("\n## ").next().unwrap();
    let documented: BTreeSet<_> = index.split('`').skip(1).step_by(2).collect();
    let tokens = builtin_tokens(Variant::Dark);
    let mut keys = BTreeSet::new();
    for (section, value) in tokens.export_table() {
        if section == "style" { continue; }
        for name in value.as_table().unwrap().keys() {
            if section == "window" && matches!(name.as_str(), "caption" | "ground") { continue; }
            keys.insert(format!("{section}.{name}"));
        }
    }
    for key in tokens.styles.keys() {
        keys.insert(format!("style.{}.{}", key.component, key.part));
    }
    keys.extend(StyleState::ALL.iter().map(|state| state.as_str().to_owned()));
    // Optional assets, nested keys and recipe fields need not occur in the built-in theme.
    keys.extend([
        "name", "base", "extends", "font.ui", ".family", ".weight", ".style", ".stretch",
        "icon.stroke", "icon.set", "window.caption.bg", "window.caption.fg",
        "window.ground.image", "window.ground.fit", "window.ground.align", "window.ground.opacity",
        "window.ground.tint", "window.ground.attach", "window.ground.min_contrast", "window.ground.gradient.angle",
        "window.ground.gradient.stops", "window.ground.pattern.kind", "window.ground.pattern.color",
        "window.ground.pattern.spacing", "window.ground.pattern.size", "window.ground.pattern.seed",
        "bg", "fg", "border", "border_width", "border.width", "radius", "shadow", "shadow_x", "shadow_y",
        "shadow_blur", "padding", "padding_x", "padding_y",
    ].map(str::to_owned));
    keys.retain(|key| !documented.contains(key.as_str()));
    assert!(keys.is_empty(), "missing from docs/themes.md All keys: {keys:?}");
}

#[test]
fn worked_example_loads_as_a_user_theme() {
    let worked = GUIDE.split_once("\n## Worked example").unwrap().1;
    let example = worked.split_once("```toml").unwrap().1.split_once("```").unwrap().0;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("outer-space.toml"), example).unwrap();
    let (catalog, notices) = ThemeCatalog::scan(dir.path());
    assert!(notices.is_empty(), "{notices:?}");
    let appearance = Appearance { theme: ThemeRef("outer-space".into()), ..Default::default() };
    let (theme, errors) = catalog.resolve(&appearance, Variant::Light);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(theme.variant, Variant::Dark);
    assert_eq!(theme.line(LineRole::Prose), 1.7);
}
