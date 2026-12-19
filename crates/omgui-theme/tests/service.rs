use omgui_theme::{Interaction, api::{ThemeCommand, ThemeService}};
use omgui_settings::app::ThemePreferences;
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
        ThemeService::new(root.path(), &ThemePreferences).edit(true, ThemeCommand::Select { id: "shared".into() }).unwrap();
    }
    let a = ThemeService::new(first.path(), &ThemePreferences);
    let b = ThemeService::new(second.path(), &ThemePreferences);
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
fn chat_thought_stream_override_and_reset_persist() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("themes")).unwrap();
    fs::write(dir.path().join("themes/parent.toml"), "base = 'dark'\nchat.thought_stream = 'omp'\n").unwrap();
    let service = ThemeService::new(dir.path(), &ThemePreferences);
    service.edit(true, ThemeCommand::Select { id: "parent".into() }).unwrap();
    let base = service.read(true, None).unwrap();
    assert_eq!(base.values["chat.thought_stream"], "omp");
    service.edit(true, ThemeCommand::Override { key: "chat.thought_stream".into(), value: Some("claude".into()) }).unwrap();
    let changed = service.read(true, Some(&base.revision)).unwrap();
    assert_eq!(changed.values["chat.thought_stream"], "claude");
    assert_eq!(changed.overrides["chat.thought_stream"], "claude");
    assert_eq!(changed.sources["chat.thought_stream"], "Profile override");
    service.edit(true, ThemeCommand::Override { key: "chat.thought_stream".into(), value: None }).unwrap();
    let reset = service.read(true, Some(&changed.revision)).unwrap();
    assert_eq!(reset.values["chat.thought_stream"], "omp", "resetting the override falls back to the theme value");
    assert!(!reset.overrides.contains_key("chat.thought_stream"));
    let invalid = ThemeCommand::Override { key: "chat.thought_stream".into(), value: Some("unknown".into()) };
    assert_eq!(service.edit(true, invalid).unwrap_err().code, omgui_util_api::error::Errc::InvalidArgument);
}

#[test]
fn standalone_theme_edits_round_trip_without_replacing_the_source_profile() {
    let dir = tempfile::tempdir().unwrap();
    let service = ThemeService::new(dir.path(), &ThemePreferences);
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
