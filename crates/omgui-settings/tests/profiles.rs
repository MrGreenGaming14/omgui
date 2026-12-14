use omgui_settings::app::{ActivityBarPlacement, Appearance, Axis, Bar, Button, Instances, Layout, Origin, ParamSpec, ParamType, Place, Profile, ProfileStore, ThemeRef, Tile, TileDef, TilePresentation, valid_slug};
use omgui_util::error::Errc;
use std::fs::{self, File};
use std::path::{Path, PathBuf};

fn store() -> (tempfile::TempDir, ProfileStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path().join("profiles"));
    (dir, store)
}

fn button(id: &str, label: &str, steps: &[&str], file: Option<&str>) -> Button {
    Button {
        id: id.into(), label: label.into(), icon: None, tooltip: None,
        keys: None, icon_only: false,
        steps: steps.iter().map(|s| s.to_string()).collect(),
        script: None, file: file.map(PathBuf::from),
    }
}

fn complex_profile() -> Profile {
    Profile {
        version: 1,
        name: "Original".into(),
        origin: Origin::Imported,
        chat_first: false,
        transcript_style: TilePresentation::Compact,
        composer_style: TilePresentation::Detailed,
        sidebar_style: TilePresentation::Compact,
        show_usage_summary: false,
        show_single_tab: false,
        activity_bar: ActivityBarPlacement::Right,
        activity_labels: false,
        compact_sessions: false,
        activity_pins: vec!["bar.main".into(), "terminal".into(), "future.view".into()],
        appearance: Appearance { theme: ThemeRef("nord".into()), overrides: toml::Table::new() },
        layout: Layout {
            main: Tile::Split {
                split: Axis::Column,
                ratio: 0.5,
                a: Box::new(Tile::Stack { tabs: vec!["chat".into()], active: 0 }),
                b: Box::new(Tile::Stack { tabs: vec!["tools".into()], active: 0 }),
            },
            hidden: vec![], windows: vec![],
        },
        bars: vec![Bar { id: "main".into(), place: Place::Topbar, buttons: vec!["review".into(), "run".into()] }],
        buttons: vec![
            Button { id: "review".into(), label: "Review".into(), icon: Some("eye".into()), tooltip: None, keys: Some("ctrl+shift+r".into()), icon_only: false, steps: vec![], script: None, file: None },
            Button { tooltip: Some("run it".into()), ..button("run", "Run", &["notify: run"], None) },
            Button { script: Some("notify(\"macro\");".into()), ..button("macro", "Macro", &[], None) },
            Button { icon: Some("play".into()), icon_only: true, ..button("play", "Play", &[], Some("play.rhai")) },
        ],
        tiles: vec![TileDef {
            id: "actions".into(),
            api: 1,
            title: "GitHub Actions".into(),
            icon: Some("play".into()),
            file: "tiles/actions.rhai".into(),
            instances: Instances::Multi,
            params: [("limit".to_owned(), ParamSpec { r#type: ParamType::Number, label: "Runs".into(), default: Some(10.into()) })].into(),
            capabilities: vec!["shell".into(), "timer".into()],
        }],
    }
}

#[test]
fn creating_profiles_round_trip_collide_and_reserve_command_slugs() {
    let (_dir, store) = store();
    let mut expected = complex_profile();
    let slug = store.create("My Profile", &expected).unwrap();
    assert_eq!(slug, "my-profile");
    expected.name = "My Profile".into();
    assert_eq!(store.load(&slug).unwrap(), expected);

    fs::create_dir_all(store.dir("new")).unwrap();
    fs::write(store.path("new"), "version = 1\nname = \"External\"\n").unwrap();
    let template = Profile::default();
    for (name, slug) in [
        ("My Profile", "my-profile-2"), ("MY PROFILE", "my-profile-3"),
        ("New", "new-2"), ("Preview Chat First", "preview-chat-first-2"),
    ] {
        assert_eq!(store.create(name, &template).unwrap(), slug);
    }
    assert!(store.list().contains(&("new".to_owned(), "External".to_owned())));
    assert_eq!(store.load("new").unwrap().name.as_str(), "External");

    // save keeps a load round trip intact
    let mut edited = expected;
    edited.buttons[0].label = "Reviewed".into();
    store.save(&slug, &edited).unwrap();
    assert_eq!(store.load(&slug).unwrap(), edited);
}

#[test]
fn profile_without_layout_or_workspace_style_keeps_the_legacy_dock() {
    let (_dir, store) = store();
    fs::create_dir_all(store.dir("legacy")).unwrap();
    fs::write(store.path("legacy"), "name = \"Legacy\"\n").unwrap();
    let profile = store.load("legacy").unwrap();
    assert_eq!(profile.version, 1);
    assert!(!profile.chat_first);
    assert_eq!(profile.activity_bar, ActivityBarPlacement::Hidden);
    assert_eq!([profile.transcript_style, profile.composer_style, profile.sidebar_style], [TilePresentation::Preset; 3]);
    let Tile::Split { split: Axis::Row, a: sidebar, b: main, .. } = &profile.layout.main else { panic!("{:?}", profile.layout.main) };
    let Tile::Split { split: Axis::Row, a: chat, b: tools, .. } = main.as_ref() else { panic!("{main:?}") };
    for (tile, ids) in [(sidebar, &["sidebar"][..]), (chat, &["chat"][..]), (tools, &["diff", "files", "terminal", "tools"][..])] {
        let Tile::Stack { tabs, active } = tile.as_ref() else { panic!("{tile:?}") };
        assert_eq!(tabs.as_slice(), ids);
        assert_eq!(*active, 0, "{ids:?}");
    }
}

#[test]
fn an_empty_activity_bar_is_not_replaced_by_defaults_after_saving() {
    let (_dir, store) = store();
    let profile = Profile { activity_bar: ActivityBarPlacement::Hidden, activity_pins: Vec::new(), ..Profile::default() };
    let slug = store.create("No shortcuts", &profile).unwrap();
    let loaded = store.load(&slug).unwrap();
    assert_eq!(loaded.activity_bar, ActivityBarPlacement::Hidden);
    assert!(loaded.activity_pins.is_empty());
}

#[test]
fn load_errors_validate_version_slug_and_disk() {
    for good in ["default", "a", "my-profile", "a1-b2", "0"] {
        assert!(valid_slug(good), "{good}");
    }
    for bad in ["", "A", "My Profile", "a/b", "a\\b", "..", ".", "a.b", "café", "con", "CON", "nul", "com1", "lpt9", "aux", "prn"] {
        assert!(!valid_slug(bad), "{bad}");
    }

    let (_dir, store) = store();
    fs::create_dir_all(store.dir("v2")).unwrap();

    fs::write(store.path("v2"), "version = 2\nname = \"Future\"\n").unwrap();
    let err = store.load("v2").unwrap_err();
    assert!(err.code == Errc::Unsupported && err.msg.contains("schema version 2") && err.msg.contains("update the app"), "{err:?}");

    fs::write(store.path("v2"), "[broken\n").unwrap();
    assert_eq!(store.load("v2").unwrap_err().code, Errc::Parse);
    assert_eq!(store.load("nope").unwrap_err().code, Errc::NotFound);

    // invalid slugs are rejected up front on every entry point
    assert!(store.load("../escape").unwrap_err().code == Errc::InvalidArgument);
    assert!(store.load("con").unwrap_err().code == Errc::InvalidArgument);
    assert!(store.save("a/b", &Profile::default()).unwrap_err().code == Errc::InvalidArgument);
    assert!(store.delete("..", "default").unwrap_err().code == Errc::InvalidArgument);
    assert!(store.create_from("x", &Profile::default(), "../nope").unwrap_err().code == Errc::InvalidArgument);

    // a non-directory root fails cleanly with no stray staging dirs
    let dir = tempfile::tempdir().unwrap();
    let blocker = dir.path().join("blocker");
    fs::write(&blocker, "not a directory").unwrap();
    let store = ProfileStore::new(blocker);
    assert!(store.create("p", &Profile::default()).is_err());
    assert!(store.create_from("q", &Profile::default(), "s").is_err());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "no stray staging dirs");
}

#[test]
fn stamps_track_files_assets_and_changes() {
    let (_dir, store) = store();
    let slug = store.create("assets", &Profile::default()).unwrap();
    let scripts = store.dir(&slug).join("scripts");
    let fonts = store.dir(&slug).join("fonts");
    fs::create_dir_all(scripts.join("sub")).unwrap();
    fs::create_dir_all(fonts.join("sub")).unwrap();
    fs::write(scripts.join("play.rhai"), "print(1);").unwrap();
    fs::write(scripts.join("sub/helper.rhai"), "fn h() {}").unwrap();
    fs::write(fonts.join("sub/code.ttf"), b"font").unwrap();

    let before = store.stamps(&slug);
    assert_eq!(before.scripts.keys().map(PathBuf::as_path).collect::<Vec<_>>(), [Path::new("play.rhai"), Path::new("sub/helper.rhai")]);
    assert_eq!(before.fonts.keys().map(PathBuf::as_path).collect::<Vec<_>>(), [Path::new("sub/code.ttf")]);
    let extra = scripts.join("extra.rhai");
    fs::write(&extra, "x").unwrap();
    assert!(store.stamps(&slug).scripts.contains_key(Path::new("extra.rhai")));
    fs::remove_file(extra).unwrap();
    assert_eq!(store.stamps(&slug).scripts, before.scripts);

    let profile = store.path(&slug);
    let edited = fs::read_to_string(&profile).unwrap().replace("assets", "assetz");
    for (path, bytes) in [(scripts.join("play.rhai"), b"print(2);".as_slice()), (profile, edited.as_bytes())] {
        let meta = fs::metadata(&path).unwrap();
        let modified = meta.modified().unwrap();
        fs::write(&path, bytes).unwrap();
        File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
        let after = fs::metadata(&path).unwrap();
        assert_eq!((after.len(), after.modified().unwrap()), (meta.len(), modified), "{path:?}");
    }
    let after = store.stamps(&slug);
    assert_ne!(after.profile.as_ref().unwrap(), before.profile.as_ref().unwrap());
    assert_ne!(after.scripts[Path::new("play.rhai")], before.scripts[Path::new("play.rhai")]);
    assert!(store.profile_stamp("../escape").is_none());
    assert!(store.profile_stamp("nope").is_none());
}

#[test]
fn create_from_copies_assets_and_keeps_origin() {
    let (_dir, store) = store();
    let source = store.create("source", &Profile::default()).unwrap();
    let scripts = store.dir(&source).join("scripts");
    let fonts = store.dir(&source).join("fonts");
    fs::create_dir_all(scripts.join("sub")).unwrap();
    fs::create_dir_all(&fonts).unwrap();
    fs::write(scripts.join("play.rhai"), "print(1);").unwrap();
    fs::write(scripts.join("sub/h.rhai"), "h").unwrap();
    fs::write(fonts.join("code.otf"), b"font").unwrap();

    let imported = Profile { origin: Origin::Imported, buttons: vec![button("play", "Play", &[], Some("play.rhai"))], ..Profile::default() };
    let slug = store.create_from("derived", &imported, &source).unwrap();
    let loaded = store.load(&slug).unwrap();
    assert_eq!(loaded.origin, Origin::Imported, "imported origin is preserved");
    assert_eq!(loaded.name.as_str(), "derived");
    assert_eq!(loaded.buttons[0].file.as_deref(), Some(Path::new("play.rhai")));
    assert_eq!(fs::read_to_string(store.dir(&slug).join("scripts/play.rhai")).unwrap(), "print(1);");
    assert_eq!(fs::read_to_string(store.dir(&slug).join("scripts/sub/h.rhai")).unwrap(), "h");
    assert_eq!(fs::read(store.dir(&slug).join("fonts/code.otf")).unwrap(), b"font");

    // assets are copies, not shared references; the source profile is untouched
    fs::write(scripts.join("play.rhai"), "print(99);").unwrap();
    assert_eq!(fs::read_to_string(store.dir(&slug).join("scripts/play.rhai")).unwrap(), "print(1);");
    assert_eq!(store.load(&source).unwrap().name.as_str(), "source");

    // An absent source falls back to a profile with no assets.
    let orphan = store.create_from("orphan", &Profile::default(), "gone").unwrap();
    assert!(!store.dir(&orphan).join("scripts").exists(), "no assets are fabricated");
}

#[cfg(unix)]
#[test]
fn create_from_does_not_follow_symlinks() {
    use std::os::unix::fs::symlink;
    let (_dir, store) = store();
    let source = store.create("source", &Profile::default()).unwrap();
    let scripts = store.dir(&source).join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    let secret = tempfile::tempdir().unwrap();
    fs::write(secret.path().join("secret.txt"), "top secret").unwrap();
    symlink(secret.path().join("secret.txt"), scripts.join("leak.txt")).unwrap();
    let slug = store.create_from("copy", &Profile::default(), &source).unwrap();
    assert!(!store.dir(&slug).join("scripts/leak.txt").exists(), "symlinks are not copied");
}

#[test]
fn recover_never_touches_the_active_profile() {
    let (dir, store) = store();
    let slug = store.create("keep", &Profile::default()).unwrap();
    let original = fs::read_to_string(store.path(&slug)).unwrap();

    let recovery = dir.path().join("profiles/.recovery");
    let mut snapshot = Profile { name: "First".into(), ..Profile::default() };
    let first = store.recover(&slug, &snapshot).unwrap();
    snapshot.name = "Second".into();
    let second = store.recover(&slug, &snapshot).unwrap();
    for (path, name) in [(&first, "First"), (&second, "Second")] {
        assert!(path.starts_with(&recovery), "{path:?}");
        let saved: toml::Table = fs::read_to_string(path).unwrap().parse().unwrap();
        assert_eq!(saved["name"].as_str(), Some(name), "{path:?}");
    }
    assert_eq!(fs::read_to_string(store.path(&slug)).unwrap(), original, "the active TOML is untouched");

    fs::remove_dir_all(&recovery).unwrap();
    fs::write(recovery, "not a directory").unwrap();
    assert!(store.recover(&slug, &snapshot).is_err());
    assert_eq!(fs::read_to_string(store.path(&slug)).unwrap(), original, "failed recovery leaves the active TOML untouched");
    assert!(!store.list().iter().any(|(s, _)| s == ".recovery"), "list never reports .recovery");
}

#[test]
fn manage_profiles_rename_delete_and_broken() {
    let (_dir, store) = store();
    store.create("good", &Profile::default()).unwrap();
    fs::create_dir_all(store.dir("broken")).unwrap();
    fs::write(store.path("broken"), "this is not toml [").unwrap();
    let active = store.create("active", &Profile::default()).unwrap();
    store.create("other", &Profile::default()).unwrap();

    // broken profiles still list with their slug as name and stay deletable
    assert!(store.list().contains(&("broken".to_string(), "broken".to_string())));
    assert_eq!(store.load("broken").unwrap_err().code, Errc::Parse);

    // rename changes only the name, never the slug
    store.rename("good", "After").unwrap();
    assert!(store.list().contains(&("good".to_string(), "After".to_string())));
    assert!(store.rename("good", "   ").unwrap_err().code == Errc::InvalidArgument);
    assert_eq!(store.load("good").unwrap().name.as_str(), "After");

    // deleting the active profile is refused as Busy; others delete down to the
    // last profile, which is refused
    assert!(store.delete(&active, &active).unwrap_err().code == Errc::Busy);
    assert!(store.dir(&active).exists());
    store.delete("broken", &active).unwrap();
    assert!(!store.dir("broken").exists());
    store.delete("other", &active).unwrap();
    store.delete("good", &active).unwrap();
    assert_eq!(store.list().len(), 1);
    assert!(store.delete(&active, "elsewhere").unwrap_err().code == Errc::Rejected);
    assert!(store.dir(&active).exists());
}
