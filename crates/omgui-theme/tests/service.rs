use omgui_theme::{Interaction, api::{ThemeCommand, ThemeService}};
use std::fs;

#[test]
fn independent_hosts_can_render_and_edit_the_same_theme_id_without_node() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    for (root, color) in [(&first, "#814722"), (&second, "#351762")] {
        let dir = root.path().join("themes");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("parent.toml"), format!("base = 'light'\ncolor.accent = '{color}'\n")).unwrap();
        fs::write(dir.join("shared.toml"), "extends = 'parent'\nstyle.button.primary.hover.bg = 'accent'\n").unwrap();
        ThemeService::new(root.path()).edit(true, ThemeCommand::Select { id: "shared".into() }).unwrap();
    }
    let a = ThemeService::new(first.path());
    let b = ThemeService::new(second.path());
    let (catalog, notices) = a.catalog();
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!(catalog.theme_children("parent"), ["shared"]);
    let one = a.read(true, None).unwrap();
    let two = b.read(true, Some(&one.revision)).unwrap();
    let hover = Interaction { hovered: true, ..Default::default() };
    assert_eq!(one.variant, "light");
    assert_eq!(one.recipes.style("button.primary", hover).unwrap()["bg"], "#814722");
    assert_eq!(two.recipes.style("button.primary", hover).unwrap()["bg"], "#351762");
    assert!(a.read(true, Some(&one.revision)).is_none());
    a.edit(true, ThemeCommand::Override { key: "color.accent".into(), value: Some("#31a065".into()) }).unwrap();
    let changed = a.read(true, Some(&one.revision)).unwrap();
    assert_eq!(changed.recipes.style("button.primary", hover).unwrap()["bg"], "#31a065");
    assert_eq!(changed.sources["color.accent"], "Profile override");
    assert!(b.read(true, Some(&two.revision)).is_none());
    let wire = serde_json::to_value(&changed).unwrap();
    assert_eq!(wire["schemaVersion"], 1);
    let recipe = &wire["recipes"]["button.primary"];
    let face = recipe["states"][2].as_u64().unwrap() as usize;
    assert_eq!(recipe["faces"][face]["bg"], "#31a065");
}

#[test]
fn standalone_theme_edits_round_trip_without_replacing_the_source_profile() {
    let dir = tempfile::tempdir().unwrap();
    let service = ThemeService::new(dir.path());
    service.edit(false, ThemeCommand::Select { id: "system".into() }).unwrap();
    let light = service.read(false, None).unwrap();
    assert_eq!(light.variant, "light");
    assert_eq!(service.read(true, Some(&light.revision)).unwrap().variant, "dark");
    service.edit(false, ThemeCommand::Plain { value: true }).unwrap();
    service.edit(false, ThemeCommand::Override { key: "color.accent".into(), value: Some("#234abc".into()) }).unwrap();
    service.edit(false, ThemeCommand::Save { id: "copy".into(), name: "Copy".into(), include_sizing: true, extend: false }).unwrap();
    service.edit(false, ThemeCommand::Export { id: "portable".into(), name: "Portable".into() }).unwrap();
    assert_eq!(service.read(false, None).unwrap().active, "copy");
    service.edit(false, ThemeCommand::Delete { id: "copy".into() }).unwrap();
    assert_eq!(service.read(false, None).unwrap().active, "system");
    service.edit(false, ThemeCommand::Select { id: "portable".into() }).unwrap();
    let restored = service.read(false, None).unwrap();
    assert_eq!(restored.values["color.accent"], "#234abc");
    assert_eq!(restored.values["window.plain"], "true");
    assert!(!restored.choices.iter().any(|theme| theme.id == "copy"));
}
