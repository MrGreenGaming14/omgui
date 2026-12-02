use std::fs::{self, File};
use std::path::PathBuf;
use std::time::SystemTime;

use omgui_settings::app::{Bar, Button, ConfigStore, Layout, Origin, Place, ThemeRef, Tile, WindowTab};

use super::*;
use crate::app::tests::TestApp;
use crate::shell::{self, windows::Detached};
use crate::shell::palette::CommandId;

fn tick(test: &mut TestApp) { test.send(Message::Shell(shell::Msg::CheckProfile)); }

fn age(app: &mut App) { app.profiles.dirty = Some(Instant::now() - DEBOUNCE); }

fn dirty_edit(test: &mut TestApp) {
    test.app.shell.tiles.open("usage", true);
    observe_layout(&mut test.app);
    age(&mut test.app);
}

fn button(id: &str, file: Option<&str>) -> Button {
    Button {
        id: id.into(), label: id.into(), icon: None, tooltip: None,
        keys: None, icon_only: false, script: None, file: file.map(PathBuf::from),
        steps: if file.is_none() { vec!["notify: inline".into()] } else { Vec::new() },
    }
}
fn gated(id: &str, file: Option<&str>) -> Button {
    Button {
        id: id.into(), label: id.into(), icon: None, tooltip: None,
        keys: None, icon_only: false, script: None, file: file.map(PathBuf::from),
        steps: if file.is_none() { vec!["prompt: hi".into(), "shell: echo hi".into()] } else { Vec::new() },
    }
}

fn other() -> Profile {
    Profile {
        name: "Other".into(),
        appearance: omgui_settings::app::Appearance { theme: ThemeRef("light".into()), ..Default::default() },
        layout: Layout {
            main: Tile::Stack { tabs: vec!["chat".into(), "usage".into()], active: 1 },
            windows: vec![WindowTab { tab: "files".into(), width: 640.0, height: 480.0 }],
            hidden: vec![],
        },
        buttons: vec![button("new", None), button("bad", Some("absent.rhai"))],
        ..Profile::default()
    }
}
fn bar(id: &str, buttons: &[&str]) -> Bar {
    Bar { id: id.into(), place: Place::Topbar, buttons: buttons.iter().map(|s| s.to_string()).collect() }
}

fn key_button(id: &str) -> Button {
    let mut button = button(id, None);
    button.keys = Some("ctrl+shift+r".into());
    button
}
fn pending_run(app: &App) -> u64 {
    match app.shell.windows.overlay.as_ref() {
        Some(shell::windows::Overlay::ConfirmScript { run }) => *run,
        other => panic!("expected a ConfirmScript overlay, got {other:?}"),
    }
}

fn ext_profile() -> Profile { Profile { name: "External".into(), ..Profile::default() } }

fn recovered(app: &App) -> Profile {
    let dir = app.services.dirs.data.join("profiles").join(".recovery");
    let files: Vec<_> = fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path()).collect();
    assert_eq!(files.len(), 1);
    let notice = app.shell.notice.as_deref().unwrap_or_default();
    assert!(notice.contains(&files[0].display().to_string()), "recovery path missing from {notice:?}");
    toml::from_str(&fs::read_to_string(&files[0]).unwrap()).unwrap()
}

fn with_other(test: &mut TestApp) -> ProfileStore {
    let store = test.app.profiles.store.clone();
    store.save("other", &other()).unwrap();
    store
}

#[test]
fn legacy_table_seeds_only_a_missing_default_directory() {
    let data = tempfile::tempdir().unwrap();
    let config = ConfigStore::in_dir(data.path());
    fs::write(config.path(), "version = 1\n[theme]\nname = 'dark'\n").unwrap();
    let saved = config.load().unwrap();
    let (state, notice) = State::load(data.path(), &saved);
    assert_eq!(notice, None);
    assert_eq!(state.store.load("default").unwrap().appearance.theme.as_str(), "dark");
    config.edit(|config| config.project_tabs = true).unwrap();
    assert!(config.load().unwrap().legacy_theme.is_none());

    let path = state.store.path("default");
    fs::remove_file(&path).unwrap();
    let (state, notice) = State::load(data.path(), &saved);
    assert!(state.broken);
    assert_eq!(state.slug, "default");
    assert_eq!(state.profile, Profile::default());
    assert!(notice.unwrap().contains(&path.display().to_string()));
    assert!(!path.exists(), "a missing profile.toml in an existing directory is not seeded");
}

#[test]
fn external_edits_reconcile_with_dirty_state_across_breakage_and_io_failure() {
    // Same size and mtime still detect an edit.
    let mut test = App::test("profile-theme");
    let path = test.app.profiles.store.path("default");
    let dark = "name = 'Default'\n[theme]\nname = 'dark' #\n";
    let light = "name = 'Default'\n[theme]\nname = 'light' \n";
    assert_eq!(dark.len(), light.len());
    let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    for (content, theme) in [(dark, "dark"), (light, "light")] {
        fs::write(&path, content).unwrap();
        File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
        tick(&mut test);
        assert_eq!(test.app.shell.appearance.theme.as_str(), theme);
    }

    // A valid external write displaces dirty edits onto a recovered copy, both
    // on tick and at a switch flush.
    for switching in [false, true] {
        let mut test = App::test("profile-race");
        let store = with_other(&mut test);
        test.app.shell.tiles.open("usage", true);
        rename_active(&mut test.app, "Unsaved");
        let displaced = snapshot(&test.app);
        store.save("default", &ext_profile()).unwrap();
        if switching {
            let _ = switch(&mut test.app, "other", false);
        } else {
            observe_layout(&mut test.app); // a fresh edit restarts the debounce
            age(&mut test.app);
            tick(&mut test);
        }
        assert_eq!(store.load("default").unwrap(), ext_profile());
        assert_eq!(recovered(&test.app), displaced);
        assert_eq!(test.app.profiles.profile.name, if switching { "Other" } else { "External" });
        assert!(test.app.profiles.dirty.is_none());
    }

    // Malformed file: keep live edits and never overwrite; repair then recovers.
    let mut test = App::test("profile-repair");
    let path = test.app.profiles.store.path("default");
    fs::write(&path, "[theme\n").unwrap();
    tick(&mut test);
    assert!(test.app.profiles.broken);
    assert!(test.app.shell.notice.as_deref().unwrap().contains(&path.display().to_string()));
    dirty_edit(&mut test);
    tick(&mut test);
    assert_eq!(fs::read_to_string(path).unwrap(), "[theme\n");
    assert!(test.app.profiles.dirty.is_some() && test.app.shell.tiles.contains("usage"));
    test.app.profiles.store.save("default", &Profile { name: "Repaired".into(), ..Profile::default() }).unwrap();
    tick(&mut test);
    assert!(!test.app.profiles.broken);
    assert_eq!(test.app.profiles.profile.name, "Repaired");
    assert!(test.app.profiles.dirty.is_none());
    assert_ne!(recovered(&test.app).layout, Layout::default());
    dirty_edit(&mut test);
    tick(&mut test);
    assert_eq!(test.app.profiles.store.load("default").unwrap().layout, test.app.shell.tiles.to_layout());

    // Recovery write failure: leave disk untouched and park the switch.
    let mut test = App::test("profile-recovery-io");
    let store = with_other(&mut test);
    let blocked = test.app.services.dirs.data.join("profiles").join(".recovery");
    fs::write(&blocked, "not a directory").unwrap();
    rename_active(&mut test.app, "Unsaved");
    store.save("default", &ext_profile()).unwrap();
    age(&mut test.app);
    tick(&mut test);
    assert!(test.app.shell.notice.as_deref().unwrap().contains("Can't recover"));
    let _ = switch(&mut test.app, "other", false);
    assert_eq!(test.app.profiles.discard_target.as_deref(), Some("other"));
    assert_eq!(test.app.profiles.slug, "default");
    assert_eq!(test.app.profiles.profile.name, "Unsaved");
    assert!(test.app.profiles.dirty.is_some());
    assert_eq!(store.load("default").unwrap(), ext_profile());
    fs::remove_file(blocked).unwrap();
    tick(&mut test);
    assert_eq!(test.app.profiles.profile.name, "External");
    assert_eq!(recovered(&test.app).name, "Unsaved");
}

#[test]
fn switch_flushes_guards_broken_targets_and_defers_config_switches() {
    // Flushing live layout applies the target even when a button fails.
    let mut test = App::test("profile-switch");
    let store = with_other(&mut test);
    let _ = shell::windows::detach(&mut test.app, Detached::Tab("diff".into()));
    test.app.shell.tiles.open("usage", true);
    let before = snapshot(&test.app);
    let _ = switch(&mut test.app, "other", false);
    assert_eq!(store.load("default").unwrap(), before);
    assert_eq!(test.app.services.config.load().unwrap().profile, "other");
    assert_eq!(test.app.profiles.slug, "other");
    assert_eq!(snapshot(&test.app), other());
    assert!(test.app.profiles.programs["new"].is_ok());
    assert!(test.app.profiles.programs["bad"].is_err());
    assert!(!test.app.shell.windows.is_detached("diff"));
    assert!(test.app.shell.windows.is_detached("files"));
    assert!(test.app.profiles.dirty.is_none());

    // Leaving a broken profile needs an explicit discard only when dirty.
    for dirty in [false, true] {
        let mut test = App::test("profile-broken-switch");
        let store = with_other(&mut test);
        let path = store.path("default");
        fs::write(&path, "not valid profile").unwrap();
        tick(&mut test);
        assert!(test.app.profiles.broken);
        if dirty { rename_active(&mut test.app, "Unsaved"); }
        let _ = switch(&mut test.app, "other", false);
        if dirty {
            assert_eq!(test.app.profiles.slug, "default");
            assert_eq!(test.app.profiles.discard_target.as_deref(), Some("other"));
            assert_eq!(test.app.profiles.profile.name, "Unsaved");
            let _ = switch(&mut test.app, "other", true);
        }
        assert!(!test.app.profiles.broken);
        assert_eq!(test.app.profiles.slug, "other");
        assert_eq!(test.app.profiles.discard_target, None);
        assert_eq!(fs::read_to_string(path).unwrap(), "not valid profile");
    }

    // A missing target or a failed config commit never discards live edits.
    let mut test = App::test("profile-target");
    rename_active(&mut test.app, "Unsaved");
    let _ = switch(&mut test.app, "missing", false);
    assert_eq!(test.app.profiles.slug, "default");
    assert_eq!(test.app.profiles.discard_target, None);
    assert_eq!(test.app.profiles.store.load("default").unwrap().name, "Default");
    with_other(&mut test);
    fs::write(test.app.services.config.path(), "not valid config").unwrap();
    let _ = switch(&mut test.app, "other", true);
    assert_eq!(test.app.profiles.slug, "default");
    assert_eq!(test.app.profiles.profile.name, "Unsaved");
    assert!(test.app.profiles.dirty.is_some());
    assert_eq!(test.app.profiles.discard_target, None);

    // External config switches wait for the next tick and are not retried
    // by unrelated config edits.
    let mut test = App::test("profile-config");
    let config = test.app.services.config.clone();
    let store = test.app.profiles.store.clone();
    config.edit(|settings| settings.profile = "other".into()).unwrap();
    sync_config(&mut test.app);
    assert_eq!(test.app.profiles.slug, "default");
    tick(&mut test);
    assert_eq!(test.app.profiles.slug, "default");
    store.save("other", &other()).unwrap();
    config.edit(|settings| settings.project_tabs = true).unwrap();
    tick(&mut test);
    assert_eq!(test.app.profiles.slug, "default");
    config.edit(|settings| settings.profile = "default".into()).unwrap();
    tick(&mut test);
    config.edit(|settings| settings.profile = "other".into()).unwrap();
    sync_config(&mut test.app);
    assert_eq!(test.app.profiles.slug, "default");
    tick(&mut test);
    assert_eq!(test.app.profiles.slug, "other");
}

#[test]
fn asset_refresh_tracks_only_changed_scripts_and_fonts_and_copies_independently() {
    // Scripts: only dependent buttons recompile on add/edit/remove.
    let mut test = App::test("profile-assets");
    let store = test.app.profiles.store.clone();
    let scripts = store.dir("default").join("scripts");
    fs::create_dir(&scripts).unwrap();
    let mut profile = store.load("default").unwrap();
    profile.buttons = vec![button("one", Some("one.rhai")), button("two", Some("two.rhai")), button("inline", None)];
    fs::write(scripts.join("one.rhai"), "notify(\"first\");").unwrap();
    fs::write(scripts.join("two.rhai"), "notify(\"second\");").unwrap();
    store.save("default", &profile).unwrap();
    tick(&mut test);
    let app = &mut test.app;
    app.shell.tiles.open("usage", true);
    shell::edit_appearance(app, |appearance| appearance.theme = ThemeRef("light".into()));
    observe_layout(app);
    app.profiles.dirty = Some(Instant::now() + Duration::from_secs(60));
    let dirty = app.profiles.dirty;
    let live = snapshot(app);
    let first = scripts.join("one.rhai");
    let before = fs::metadata(&first).unwrap();
    fs::write(&first, vec![b')'; before.len() as usize]).unwrap();
    File::options().write(true).open(&first).unwrap().set_modified(before.modified().unwrap()).unwrap();
    fs::remove_file(scripts.join("two.rhai")).unwrap();
    let _ = check(app);
    assert!(app.profiles.programs["one"].is_ok());
    assert!(app.profiles.programs["two"].is_err());
    assert!(app.profiles.programs["inline"].is_ok());
    assert_eq!(snapshot(app), live);
    assert_eq!(app.profiles.dirty, dirty);
    fs::write(scripts.join("two.rhai"), "notify(\"back\");").unwrap();
    let _ = check(app);
    assert!(app.profiles.programs["two"].is_ok());
    fs::write(scripts.join("two.rhai"), ")").unwrap();
    let _ = check(app);
    assert!(app.profiles.programs["two"].is_err());

    // Fonts: only changed bytes load; removals just refresh the theme.
    fn run_font_loads(test: &mut TestApp, expected: &[&[u8]]) {
        use iced::futures::{StreamExt, executor::block_on};
        use iced_runtime::{Action, task::into_stream};
        let before = crate::kit::theme::generation();
        let mut stream = into_stream(check(&mut test.app)).unwrap();
        let mut actual = Vec::new();
        let mut messages = Vec::new();
        block_on(async {
            while let Some(action) = stream.next().await {
                match action {
                    Action::LoadFont { bytes, channel } => {
                        assert_eq!(crate::kit::theme::generation(), before);
                        actual.push(bytes.into_owned());
                        channel.send(Ok(())).unwrap();
                    }
                    Action::Output(message) => messages.push(message),
                    _ => panic!("unexpected font task effect"),
                }
            }
        });
        actual.sort();
        assert_eq!(actual, expected.iter().map(|bytes| bytes.to_vec()).collect::<Vec<_>>());
        assert_eq!(crate::kit::theme::generation(), before);
        for message in messages { test.send(message); }
        assert_eq!(crate::kit::theme::generation(), before + 1);
    }
    let mut test = App::test("profile-font");
    let fonts = test.app.profiles.store.dir("default").join("fonts");
    fs::create_dir(&fonts).unwrap();
    let file = fonts.join("test.ttf");
    fs::write(&file, "first font").unwrap();
    fs::write(fonts.join("UPPERCASE.TTC"), "caps ttc").unwrap();
    fs::write(fonts.join("another.otf"), "another font").unwrap();
    fs::write(fonts.join("readme.txt"), "ignore").unwrap();
    run_font_loads(&mut test, &[b"another font", b"caps ttc", b"first font"]);
    shell::edit_appearance(&mut test.app, |appearance| appearance.theme = ThemeRef("light".into()));
    test.app.profiles.dirty = Some(Instant::now() + Duration::from_secs(60));
    let live = snapshot(&test.app);
    let dirty = test.app.profiles.dirty;
    fs::write(&file, "updated font").unwrap();
    run_font_loads(&mut test, &[b"updated font"]);
    fs::remove_file(file).unwrap();
    run_font_loads(&mut test, &[]);
    assert_eq!(snapshot(&test.app), live);
    assert_eq!(test.app.profiles.dirty, dirty);

    // Copies of imported state keep their own assets and origin.
    let mut test = App::test("profile-import-copy");
    let store = test.app.profiles.store.clone();
    let mut imported = store.load("default").unwrap();
    imported.origin = Origin::Imported;
    imported.buttons.push(button("one", Some("one.rhai")));
    store.save("default", &imported).unwrap();
    let source = store.dir("default");
    for file in ["scripts/one.rhai", "fonts/one.ttf"] {
        let path = source.join(file);
        fs::create_dir(path.parent().unwrap()).unwrap();
        fs::write(path, "original").unwrap();
    }
    let _ = check(&mut test.app);
    test.app.shell.tiles.open("usage", true);
    let live = snapshot(&test.app);
    let slug = store.create_from("Copy", &live, "default").unwrap();
    let copied = store.load(&slug).unwrap();
    assert_eq!(copied.origin, Origin::Imported);
    assert_eq!(copied.layout, live.layout);
    for file in ["scripts/one.rhai", "fonts/one.ttf"] {
        fs::write(source.join(file), "changed").unwrap();
        assert_eq!(fs::read_to_string(store.dir(&slug).join(file)).unwrap(), "original");
    }
}

#[cfg(windows)]
#[test]
fn script_stamp_falls_back_to_case_insensitive_keys_on_windows() {
    use std::collections::BTreeMap;

    let scripts = BTreeMap::from([
        (PathBuf::from("Scripts/one.rhai"), (SystemTime::UNIX_EPOCH, 3)),
        (PathBuf::from("two.rhai"), (SystemTime::UNIX_EPOCH, 4)),
    ]);
    let stamp = |path: &str| assets::script_stamp(&scripts, &PathBuf::from(path));
    assert_eq!(stamp("Scripts/one.rhai"), Some(&(SystemTime::UNIX_EPOCH, 3)));
    assert_eq!(stamp("scripts/one.rhai"), Some(&(SystemTime::UNIX_EPOCH, 3)));
    assert_eq!(stamp("SCRIPTS/ONE.RHAI"), Some(&(SystemTime::UNIX_EPOCH, 3)));
    assert_eq!(stamp("missing.rhai"), None);
}
#[test]
fn edit_button_adds_recompiles_and_rebuilds_the_keymap() {
    let mut test = App::test("edit-button-add");
    test.app.profiles.profile.bars = vec![bar("main", &[]), bar("side", &["keep"])];
    test.app.profiles.profile.buttons.push(button("keep", None));
    let result = edit_button(&mut test.app, None, key_button("review"), &["main".into()]);
    assert_eq!(result, Ok(()));
    assert!(test.app.profiles.dirty.is_some());
    assert_eq!(test.app.profiles.profile.buttons.last().unwrap().id, "review");
    assert_eq!(test.app.profiles.profile.bars[0].buttons, ["review"]);
    assert_eq!(test.app.profiles.profile.bars[1].buttons, ["keep"]);
    assert!(test.app.profiles.programs["review"].is_ok());
    assert!(test.app.shell.keymap.chord_for(&CommandId::from_static("button.review")).is_some());
}

#[test]
fn edit_button_renames_and_updates_bar_refs_in_place() {
    let mut test = App::test("edit-button-rename");
    test.app.profiles.profile.bars = vec![bar("main", &[])];
    edit_button(&mut test.app, None, key_button("one"), &["main".into()]).unwrap();
    edit_button(&mut test.app, None, button("two", None), &["main".into()]).unwrap();
    let renamed = Button { id: "three".into(), ..key_button("one") };
    assert_eq!(edit_button(&mut test.app, Some("one"), renamed, &["main".into()]), Ok(()));
    assert_eq!(test.app.profiles.profile.buttons[0].id, "three");
    assert_eq!(test.app.profiles.profile.bars[0].buttons, ["three", "two"]);
    assert!(test.app.profiles.programs.get("one").is_none());
    assert!(test.app.profiles.programs["three"].is_ok());
    assert!(test.app.shell.keymap.chord_for(&CommandId::from_static("button.one")).is_none());
    assert!(test.app.shell.keymap.chord_for(&CommandId::from_static("button.three")).is_some());
    // Unchecking the bar drops the reference without touching the button.
    edit_button(&mut test.app, Some("three"), button("three", None), &[]).unwrap();
    assert_eq!(test.app.profiles.profile.bars[0].buttons, ["two"]);
}

#[test]
fn edit_button_rejects_invalid_edits_without_mutating() {
    let mut test = App::test("edit-button-reject");
    test.app.profiles.profile.buttons.push(button("exists", None));
    test.app.profiles.profile.bars.push(bar("main", &[]));
    let before = test.app.profiles.profile.clone();
    assert!(edit_button(&mut test.app, None, Button { id: "Bad".into(), ..button("new", None) }, &[]).is_err());
    assert!(edit_button(&mut test.app, None, button("exists", None), &[]).unwrap_err().contains("duplicate"));
    assert!(edit_button(&mut test.app, None, button("new", None), &["missing".into()]).unwrap_err().contains("no such bar"));
    assert!(edit_button(&mut test.app, Some("ghost"), button("new", None), &[]).unwrap_err().contains("does not exist"));
    assert_eq!(test.app.profiles.profile, before);
    assert!(test.app.profiles.dirty.is_none());
}

#[test]
fn remove_button_clears_every_trace() {
    let mut test = App::test("remove-button");
    test.app.profiles.profile.buttons = vec![button("b", None)];
    test.app.profiles.profile.bars = vec![bar("main", &["b"])];
    edit_button(&mut test.app, None, key_button("a"), &["main".into()]).unwrap();
    remove_button(&mut test.app, "a");
    assert_eq!(test.app.profiles.profile.buttons.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["b"]);
    assert_eq!(test.app.profiles.profile.bars[0].buttons, ["b"]);
    assert!(test.app.profiles.programs.get("a").is_none());
    assert!(test.app.shell.keymap.chord_for(&CommandId::from_static("button.a")).is_none());
    assert!(test.app.profiles.dirty.is_some());
    remove_button(&mut test.app, "a");
    assert_eq!(test.app.profiles.profile.buttons.len(), 1);
}
#[test]
fn stale_pending_is_invalidated_by_replacing_or_removing_the_button() {
    for remove in [false, true] {
        let mut test = App::test("stale-pending-editor");
        test.app.profiles.profile.origin = Origin::Imported;
        test.app.profiles.profile.bars = vec![bar("main", &["danger"])];
        edit_button(&mut test.app, None, gated("danger", None), &["main".into()]).unwrap();
        test.command("button.danger");
        let run = pending_run(&test.app);
        assert!(script::pending(&test.app, run).is_some());
        if remove {
            remove_button(&mut test.app, "danger");
        } else {
            edit_button(&mut test.app, Some("danger"), gated("danger", None), &["main".into()]).unwrap();
        }
        assert!(script::pending(&test.app, run).is_none(), "replacing or removing the program must drop its pending approval");
    }
}

#[test]
fn rejected_edits_keep_pending_approval() {
    let mut test = App::test("rejected-edit-keeps-pending");
    test.app.profiles.profile.origin = Origin::Imported;
    test.app.profiles.profile.bars = vec![bar("main", &["danger"])];
    edit_button(&mut test.app, None, gated("danger", None), &["main".into()]).unwrap();
    test.command("button.danger");
    let run = pending_run(&test.app);
    assert!(script::pending(&test.app, run).is_some());
    let invalid = Button { id: "Bad".into(), ..gated("x", None) };
    assert!(edit_button(&mut test.app, Some("danger"), invalid, &[]).is_err());
    assert!(script::pending(&test.app, run).is_some(), "a rejected edit must not drop the pending approval");
}

#[test]
fn stale_pending_is_invalidated_by_file_replacement() {
    let mut test = App::test("stale-pending-file");
    let store = test.app.profiles.store.clone();
    let scripts = store.dir("default").join("scripts");
    fs::create_dir(&scripts).unwrap();
    let mut profile = store.load("default").unwrap();
    profile.origin = Origin::Imported;
    profile.buttons = vec![gated("read", Some("read.rhai"))];
    fs::write(scripts.join("read.rhai"), "prompt(\"hi\"); shell(\"echo hi\");").unwrap();
    store.save("default", &profile).unwrap();
    tick(&mut test);
    test.command("button.read");
    let run = pending_run(&test.app);
    assert!(script::pending(&test.app, run).is_some());
    fs::write(scripts.join("read.rhai"), "prompt(\"hi\"); shell(\"echo hi\"); // longer lines change the stamp").unwrap();
    tick(&mut test);
    assert!(script::pending(&test.app, run).is_none(), "a changed script file must drop the pending approval");
}

#[test]
fn editing_another_button_keeps_pending_approval() {
    let mut test = App::test("unrelated-edit-keeps-pending");
    test.app.profiles.profile.origin = Origin::Imported;
    test.app.profiles.profile.bars = vec![bar("main", &[])];
    edit_button(&mut test.app, None, gated("danger", None), &["main".into()]).unwrap();
    edit_button(&mut test.app, None, button("other", None), &["main".into()]).unwrap();
    test.command("button.danger");
    let run = pending_run(&test.app);
    assert!(script::pending(&test.app, run).is_some());
    edit_button(&mut test.app, Some("other"), button("other", None), &["main".into()]).unwrap();
    assert!(script::pending(&test.app, run).is_some(), "editing a different button must not drop this pending approval");
}

#[test]
fn applying_another_profile_invalidates_pending_approval() {
    let mut test = App::test("switch-invalidates-pending");
    test.app.profiles.profile.origin = Origin::Imported;
    test.app.profiles.profile.bars = vec![bar("main", &["danger"])];
    edit_button(&mut test.app, None, gated("danger", None), &["main".into()]).unwrap();
    test.command("button.danger");
    let run = pending_run(&test.app);
    assert!(script::pending(&test.app, run).is_some());
    let _ = with_other(&mut test);
    let _ = switch(&mut test.app, "other", false);
    assert!(script::pending(&test.app, run).is_none(), "applying another profile must drop pending approvals");
}

#[test]
fn apply_skips_invalid_controls_with_notices_and_keeps_compile_failures() {
    let mut test = App::test("apply-validate");
    let store = test.app.profiles.store.clone();
    let mut profile = store.load("default").unwrap();
    profile.buttons = vec![
        button("bad id", None),
        button("dup", None),
        button("dup", None),
        button("gone", Some("absent.rhai")),
        button("ok", None),
    ];
    profile.bars = vec![bar("main", &["dup", "gone", "ok"]), bar("dangling", &["nope"])];
    store.save("default", &profile).unwrap();
    tick(&mut test);
    assert_eq!(test.app.profiles.profile.buttons.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["dup", "gone", "ok"]);
    assert_eq!(test.app.profiles.profile.bars.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["main"]);
    assert_eq!(test.app.profiles.profile.bars[0].buttons, ["dup", "gone", "ok"]);
    assert!(test.app.profiles.programs["gone"].is_err(), "compile failure retained as an alert");
    assert!(test.app.profiles.programs["ok"].is_ok());
    assert_eq!(store.load("default").unwrap().buttons.len(), 5, "validation alone never saves destructively");
    let notice = test.app.shell.notice.as_deref().unwrap_or_default();
    assert!(notice.contains("Button `bad id` skipped"), "{notice}");
    assert!(notice.contains("Button `dup` skipped: duplicate id"), "{notice}");
    assert!(notice.contains("Bar `dangling` skipped"), "{notice}");
}

#[test]
fn load_skips_malformed_control_entries_with_notices() {
    let mut test = App::test("profile-malformed-controls");
    let store = test.app.profiles.store.clone();
    let path = store.path("default");
    fs::write(&path, r#"version = 1
name = "Default"
[[buttons]]
id = "ok"
label = "OK"
steps = ["notify: hi"]
[[buttons]]
id = "bad"
label = "Bad"
steps = "notify"
[[bars]]
id = "main"
place = "topbar"
buttons = ["ok"]
[[bars]]
id = "weird"
place = "sideways"
buttons = ["ok"]
"#).unwrap();
    let before = fs::read(&path).unwrap();
    tick(&mut test);
    assert_eq!(test.app.profiles.profile.buttons.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["ok"]);
    assert_eq!(test.app.profiles.profile.bars.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["main"]);
    assert!(test.app.profiles.programs["ok"].is_ok());
    assert!(!test.app.profiles.programs.contains_key("bad"));
    let notice = test.app.shell.notice.as_deref().unwrap_or_default();
    assert!(notice.contains("Button #1 `bad` skipped"), "{notice}");
    assert!(notice.contains("Bar #1 `weird` skipped"), "{notice}");
    assert_eq!(fs::read(&path).unwrap(), before, "load alone never writes");
}

#[test]
fn load_reports_structural_control_warnings_at_boot() {
    let data = tempfile::tempdir().unwrap();
    let config = ConfigStore::in_dir(data.path());
    fs::create_dir_all(data.path().join("profiles/default")).unwrap();
    let path = data.path().join("profiles/default/profile.toml");
    fs::write(&path, r#"version = 1
name = "Seed"
[[buttons]]
id = "ok"
label = "OK"
steps = ["notify: hi"]
[[buttons]]
id = "bad"
label = "Bad"
steps = "notify"
"#).unwrap();
    let before = fs::read(&path).unwrap();
    let saved = config.load().unwrap();
    let (state, notice) = State::load(data.path(), &saved);
    assert!(!state.broken);
    assert_eq!(state.profile.buttons.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["ok"]);
    let notice = notice.unwrap_or_default();
    assert!(notice.contains("Button #1 `bad` skipped"), "{notice}");
    assert_eq!(fs::read(&path).unwrap(), before, "load alone never writes");
}
