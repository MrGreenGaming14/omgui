use omgui_settings::app::{ActivityBarPlacement, Appearance, Bar, Button, Layout, Origin, Place, Profile, ProfileStore, TileDef, TileInstance, TilePresentation};
use omgui_settings_api::theme::ThemeRef;
use omgui_util_api::error::Errc;
use std::fs;
use std::io::{Cursor, Write};
use std::path::PathBuf;

fn store() -> (tempfile::TempDir, ProfileStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path().join("profiles"));
    (dir, store)
}

fn themes_dir(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("themes")
}

fn profile_entries(dir: &tempfile::TempDir) -> usize {
    fs::read_dir(dir.path().join("profiles")).map(|r| r.count()).unwrap_or(0)
}

fn portable_profile(name: &str) -> Profile {
    Profile {
        name: name.to_owned(),
        appearance: Appearance { theme: ThemeRef("nord".to_owned()), overrides: toml::Table::new() },
        bars: vec![Bar { id: "main".to_owned(), place: Place::Topbar, buttons: vec!["run".to_owned()] }],
        buttons: vec![button("run", "Run")],
        ..Profile::default()
    }
}

fn write_archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        for (name, bytes) in entries {
            let options = zip::write::SimpleFileOptions::default();
            if name.ends_with('/') {
                zip.add_directory(*name, options).unwrap();
            } else {
                zip.start_file(*name, options).unwrap();
                zip.write_all(bytes).unwrap();
            }
        }
        zip.finish().unwrap();
    }
    buf.into_inner()
}
fn button(id: &str, label: &str) -> Button {
    Button {
        id: id.into(), label: label.into(),
        actions: serde_json::from_str(r#"[{"kind":"notify","value":"hi","when":"project"}]"#).unwrap(),
        ..Default::default()
    }
}

#[test]
fn import_migrates_v1_buttons_without_installing_executable_files() {
    let (dir, store) = store();
    let path = dir.path().join("old.omgui-profile");
    let profile = br#"version = 1
name = "Old"
origin = "local"
[[buttons]]
id = "run"
label = "Run"
steps = ["open: diff", "shell: echo hi"]
[[buttons]]
id = "inline"
label = "Inline"
script = 'print(1)'
[[buttons]]
id = "file"
label = "File"
file = 'sub/helper.rhai'
[[buttons]]
id = "missing"
label = "Missing"
file = 'absent.rhai'
"#;
    fs::write(&path, write_archive(&[("profile.toml", profile), ("scripts/sub/helper.rhai", b"print(2)")])).unwrap();
    let (slug, notices) = store.import(&path).unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    let migrated = store.load(&slug).unwrap();
    assert_eq!(migrated.origin, Origin::Imported);
    assert_eq!(migrated.version, 2);
    assert_eq!(serde_json::to_value(&migrated.buttons[0].actions).unwrap(), serde_json::json!([
        {"kind":"open", "value":"diff"}, {"kind":"shell", "value":"echo hi"}
    ]));
    assert_eq!(migrated.buttons[1].legacy.as_deref(), Some("print(1)"));
    assert_eq!(migrated.buttons[2].legacy.as_deref(), Some("print(2)"));
    assert_eq!(migrated.buttons[3].legacy.as_deref(), Some("Source unavailable: scripts/absent.rhai"));
    assert!(migrated.buttons[1..].iter().all(|b| b.actions.is_empty()));
    assert!(!store.dir(&slug).join("scripts").exists());
    store.export(&slug, &path).unwrap();
    let mut zip = zip::ZipArchive::new(fs::File::open(&path).unwrap()).unwrap();
    let mut text = String::new();
    std::io::Read::read_to_string(&mut zip.by_name("profile.toml").unwrap(), &mut text).unwrap();
    assert_eq!(text.parse::<toml::Table>().unwrap()["version"].as_integer(), Some(2));
    assert_eq!(ProfileStore::decode(text.as_bytes()).unwrap().0, migrated);
}

#[test]
fn export_import_round_trips_profile_fonts_without_unreferenced_scripts() {
    let (tmp_a, store_a) = store();
    let slug = store_a.create("Portable", &portable_profile("Portable")).unwrap();
    let dir = store_a.dir(&slug);
    fs::create_dir_all(dir.join("scripts/sub")).unwrap();
    fs::create_dir_all(dir.join("fonts/sub")).unwrap();
    fs::write(dir.join("scripts/play.rhai"), "notify(\"play\");").unwrap();
    fs::write(dir.join("scripts/sub/helper.rhai"), "fn helper() {}").unwrap();
    fs::write(dir.join("fonts/code.ttf"), b"font-bytes").unwrap();
    fs::write(dir.join("fonts/sub/heading.otf"), b"heading-bytes").unwrap();
    fs::create_dir_all(themes_dir(&tmp_a)).unwrap();
    fs::write(themes_dir(&tmp_a).join("nord.toml"), b"theme = \"nord\"").unwrap();

    let zip_path = tmp_a.path().join("portable.omgui-profile");
    fs::write(&zip_path, b"old garbage").unwrap();
    let notices = store_a.export(&slug, &zip_path).unwrap();
    assert!(notices.is_empty(), "expected no export notices, got {notices:?}");

    let (tmp_b, store_b) = store();
    let (imported_slug, notices) = store_b.import(&zip_path).unwrap();
    assert_eq!(imported_slug, "portable");
    assert!(notices.is_empty(), "expected no import notices, got {notices:?}");

    let mut expected = portable_profile("Portable");
    expected.origin = Origin::Imported;
    assert_eq!(store_b.load(&imported_slug).unwrap(), expected);

    let imported_dir = store_b.dir(&imported_slug);
    assert!(!imported_dir.join("scripts").exists());
    assert_eq!(fs::read(imported_dir.join("fonts/code.ttf")).unwrap(), b"font-bytes");
    assert_eq!(fs::read(imported_dir.join("fonts/sub/heading.otf")).unwrap(), b"heading-bytes");
    assert_eq!(fs::read(themes_dir(&tmp_b).join("nord.toml")).unwrap(), b"theme = \"nord\"");
    assert_eq!(store_b.load(&imported_slug).unwrap().appearance.theme.0, "nord");
}

#[test]
fn tile_defs_and_scripts_travel_but_instances_stay_home() {
    let (tmp_a, store_a) = store();
    let tile = TileDef {
        id: "gh".into(), api: 2, title: "GitHub".into(), file: "tiles/gh.ts".into(),
        icon: None, instances: Default::default(), params: Default::default(), capabilities: vec!["shell".into()],
    };
    let mut missing = tile.clone();
    missing.id = "gone".into();
    missing.file = "gone.js".into();
    let profile = Profile { tiles: vec![tile.clone(), missing], ..Profile::default() };
    let slug = store_a.create("Tiled", &profile).unwrap();
    let dir = store_a.dir(&slug);
    fs::create_dir_all(dir.join("scripts/tiles")).unwrap();
    fs::write(dir.join("scripts/tiles/gh.ts"), "function init() { return 0 }").unwrap();
    store_a.save_tile_instance(&slug, "tile.gh", &TileInstance { saved: Some(1.into()), ..Default::default() }).unwrap();

    let zip_path = tmp_a.path().join("tiled.omgui-profile");
    let notices = store_a.export(&slug, &zip_path).unwrap();
    assert_eq!(notices, ["Script `gone.js` referenced by tile `gone` is not bundled"]);
    let names: Vec<String> = zip::ZipArchive::new(fs::File::open(&zip_path).unwrap()).unwrap().file_names().map(|n| n.unwrap().into_owned()).collect();
    assert!(!names.iter().any(|n| n.starts_with("tiles/")), "{names:?}");

    let (_tmp_b, store_b) = store();
    let (slug_b, _) = store_b.import(&zip_path).unwrap();
    let imported = store_b.load(&slug_b).unwrap();
    assert_eq!(imported.origin, Origin::Imported);
    assert_eq!(imported.tiles, profile.tiles);
    assert_eq!(fs::read(store_b.dir(&slug_b).join("scripts/tiles/gh.ts")).unwrap(), b"function init() { return 0 }");
    assert_eq!(store_b.load_tile_instance(&slug_b, "tile.gh"), None);
}

#[test]
fn import_rejects_unsafe_entries_and_writes_nothing() {
    let (tmp, store) = store();
    let path = tmp.path().join("unsafe.omgui-profile");
    let profile = ("profile.toml", b"name = 'X'".as_slice());
    for name in ["../evil", "/abs", "a\\b", "scripts/CON.rhai", "themes/LPT1.toml", "scripts/a:b.rhai"] {
        fs::write(&path, write_archive(&[profile, (name, b"x")])).unwrap();
        assert!(store.import(&path).is_err(), "{name}");
        assert_eq!(profile_entries(&tmp), 0);
        assert!(!themes_dir(&tmp).exists());
    }
    fs::write(&path, write_archive(&[profile, ("scripts/A.rhai", b"a"), ("scripts/a.rhai", b"b")])).unwrap();
    assert!(store.import(&path).is_err());
    assert_eq!(profile_entries(&tmp), 0);

    let mut buf = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        zip.start_file("profile.toml", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(b"name = \"Link\"\nversion = 1\n").unwrap();
        zip.add_symlink("scripts/ln.rhai", "play.rhai", zip::write::SimpleFileOptions::default()).unwrap();
        zip.finish().unwrap();
    }
    fs::write(&path, buf.into_inner()).unwrap();
    assert!(store.import(&path).is_err());
    assert_eq!(profile_entries(&tmp), 0);
}

#[test]
fn import_twice_gives_suffixed_slugs() {
    let (tmp, store) = store();
    let zip_path = tmp.path().join("twice.omgui-profile");
    fs::write(&zip_path, write_archive(&[
        ("profile.toml", b"name = \"Portable\"\nversion = 1\n"),
    ])).unwrap();
    let (first, _) = store.import(&zip_path).unwrap();
    let (second, _) = store.import(&zip_path).unwrap();
    assert_eq!(first, "portable");
    assert_eq!(second, "portable-2");
}

#[test]
fn import_theme_collisions_rename_or_reuse() {
    #[derive(Clone, Copy)]
    enum Dest {
        Missing,
        SameBytes,
        OtherBytes,
        Dir,
    }
    type Files<'a> = &'a [(&'a str, &'a [u8])];
    let cases: &[(Dest, &str, &str, usize, Files<'_>)] = &[
        (Dest::Missing, "new-theme", "nord", 1, &[]),
        (Dest::SameBytes, "same", "nord", 1, &[]),
        (Dest::OtherBytes, "new-theme", "nord-portable-2", 3, &[("nord.toml", b"existing-theme"), ("nord-portable.toml", b"occupied")]),
        (Dest::Dir, "new-theme", "nord-portable", 2, &[]),
    ];
    for (i, (dest, archive_theme, expected_ref, want_files, kept)) in cases.iter().enumerate() {
        let (tmp, store) = store();
        fs::create_dir_all(themes_dir(&tmp)).unwrap();
        match dest {
            Dest::Missing => {}
            Dest::SameBytes => fs::write(themes_dir(&tmp).join("nord.toml"), b"same").unwrap(),
            Dest::OtherBytes => {
                fs::write(themes_dir(&tmp).join("nord.toml"), b"existing-theme").unwrap();
                fs::write(themes_dir(&tmp).join("nord-portable.toml"), b"occupied").unwrap();
            }
            Dest::Dir => fs::create_dir_all(themes_dir(&tmp).join("nord.toml")).unwrap(),
        }
        let zip_path = tmp.path().join(format!("theme{i}.omgui-profile"));
        fs::write(&zip_path, write_archive(&[
            ("profile.toml", b"name = \"Portable\"\nversion = 1\n[theme]\nname = \"nord\"\n"),
            ("themes/nord.toml", archive_theme.as_bytes()),
        ])).unwrap();
        let (slug, notices) = store.import(&zip_path).unwrap();
        assert_eq!(slug, "portable");
        assert!(notices.is_empty(), "{notices:?}");
        let profile = store.load(&slug).unwrap();
        assert_eq!(profile.appearance.theme.0, *expected_ref);
        assert_eq!(fs::read(themes_dir(&tmp).join(format!("{expected_ref}.toml"))).unwrap(), archive_theme.as_bytes());
        for (name, bytes) in *kept {
            assert_eq!(fs::read(themes_dir(&tmp).join(name)).unwrap(), *bytes);
        }
        assert_eq!(fs::read_dir(themes_dir(&tmp)).unwrap().count(), *want_files);
        if matches!(dest, &Dest::Dir) {
            assert!(themes_dir(&tmp).join("nord.toml").is_dir());
        }
    }
}

#[test]
fn import_rejects_archives_over_the_limits() {
    let (tmp, store) = store();
    let names: Vec<String> = (0..501).map(|i| format!("scripts/s{i}.rhai")).collect();
    let mut entries: Vec<(&str, &[u8])> = vec![("profile.toml", b"name = \"Many\"\nversion = 1\n".as_slice())];
    entries.extend(names.iter().map(|n| (n.as_str(), [].as_slice())));
    let zip_path = tmp.path().join("many.omgui-profile");
    fs::write(&zip_path, write_archive(&entries)).unwrap();
    assert!(matches!(store.import(&zip_path), Err(e) if e.code == Errc::Rejected));
    assert_eq!(profile_entries(&tmp), 0);

    let big = vec![0u8; 60 * 1024 * 1024];
    let zip_path = tmp.path().join("big.omgui-profile");
    fs::write(&zip_path, write_archive(&[
        ("profile.toml", b"name = \"Big\"\nversion = 1\n"),
        ("scripts/big.rhai", &big),
    ])).unwrap();
    assert!(matches!(store.import(&zip_path), Err(e) if e.code == Errc::Rejected));
    assert_eq!(profile_entries(&tmp), 0);
}

#[test]
fn export_charges_only_written_entries_across_the_profile_and_theme() {
    let (tmp, store) = store();
    let mut p = portable_profile("Budget");
    p.buttons.clear();
    p.bars.clear();
    let slug = store.create("Budget", &p).unwrap();
    let fonts = store.dir(&slug).join("fonts");
    fs::create_dir_all(&fonts).unwrap();
    fs::File::create(fonts.join("000.ttf")).unwrap().set_len(50 * 1024 * 1024).unwrap();
    for n in 1..=497 {
        fs::write(fonts.join(format!("{n:03}.ttf")), []).unwrap();
    }
    folder_theme(&tmp, "nord", b"name='Nord'", &[("tail.ttf", b"font")]);
    let theme = themes_dir(&tmp).join("nord");
    for name in ["images", "icons"] {
        fs::create_dir(theme.join(name)).unwrap();
        fs::write(theme.join(name).join("last.png"), b"last").unwrap();
    }
    let dest = tmp.path().join("budget.omgui-profile");
    let notices = store.export(&slug, &dest).unwrap();
    assert_eq!(notices.len(), 3);
    for (notice, asset) in notices.iter().zip(["Font `000.ttf`", "Icon `last.png`", "Font `tail.ttf`"]) {
        assert!(notice.starts_with(asset) && notice.contains("limits"), "{notice}");
    }
    let mut zip = zip::ZipArchive::new(fs::File::open(dest).unwrap()).unwrap();
    assert_eq!(zip.len(), 500);
    assert_eq!(zip.by_index(0).unwrap().name().unwrap(), "profile.toml");
    assert_eq!(zip.by_index(498).unwrap().name().unwrap(), "themes/nord/theme.toml");
    assert_eq!(zip.by_index(499).unwrap().name().unwrap(), "themes/nord/images/last.png");
}

#[test]
fn import_ignores_unknown_entries_with_notices() {
    let (tmp, store) = store();
    let zip_path = tmp.path().join("clean.omgui-profile");
    fs::write(&zip_path, write_archive(&[
        ("profile.toml", b"name = \"Clean\"\nversion = 1\n"),
        ("README.md", b"docs"),
        ("extra/", b""),
        ("scripts/notes.txt", b"not a script"),
        ("themes/nord.toml", b"theme"),
    ])).unwrap();
    let (slug, notices) = store.import(&zip_path).unwrap();
    assert_eq!(slug, "clean");
    assert_eq!(notices.len(), 4, "{notices:?}");
    assert!(notices.iter().any(|n| n.contains("README.md")));
    assert!(notices.iter().any(|n| n.contains("extra/")));
    assert!(notices.iter().any(|n| n.contains("notes.txt")));
    assert!(notices.iter().any(|n| n.contains("nord")));
    assert_eq!(fs::read_dir(store.dir(&slug)).unwrap().count(), 1);
    assert!(!themes_dir(&tmp).exists());
    assert_eq!(store.load(&slug).unwrap().appearance.theme.0, "system");
}

#[test]
fn import_requires_a_valid_profile_toml_before_writing() {
    let (tmp, store) = store();
    let zip_path = tmp.path().join("bad.omgui-profile");
    fs::write(&zip_path, write_archive(&[("scripts/x.rhai", b"print(1);")])).unwrap();
    assert!(matches!(store.import(&zip_path), Err(e) if e.code == Errc::Parse));
    fs::write(&zip_path, write_archive(&[("profile.toml", b"not toml [")])).unwrap();
    assert!(matches!(store.import(&zip_path), Err(e) if e.code == Errc::Parse));
    assert_eq!(profile_entries(&tmp), 0);
}

#[test]
fn export_skips_missing_or_unreadable_assets_with_warnings() {
    let (tmp_a, store_a) = store();
    let mut p = portable_profile("Warny");
    p.tiles = ["present", "gone"].map(|id| TileDef {
        id: id.into(), api: 1, title: id.into(), file: format!("{id}.rhai").into(), icon: None,
        instances: Default::default(), params: Default::default(), capabilities: vec![],
    }).into();
    let slug = store_a.create("Warny", &p).unwrap();
    fs::create_dir_all(store_a.dir(&slug).join("scripts")).unwrap();
    fs::write(store_a.dir(&slug).join("scripts/present.rhai"), b"print(1);").unwrap();
    fs::create_dir_all(themes_dir(&tmp_a)).unwrap();
    fs::write(themes_dir(&tmp_a).join("nord.toml"), b"theme").unwrap();
    let zip_path = tmp_a.path().join("warny.omgui-profile");
    let notices = store_a.export(&slug, &zip_path).unwrap();
    assert!(notices.iter().any(|n| n.contains("gone.rhai")), "{notices:?}");
    let (_, store_b) = store();
    let (slug2, _) = store_b.import(&zip_path).unwrap();
    assert_eq!(slug2, "warny");
    assert!(store_b.dir(&slug2).join("scripts/present.rhai").is_file());
    assert!(!store_b.dir(&slug2).join("scripts/gone.rhai").exists());

    fn link_scripts(dir: &std::path::Path) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.join("real-scripts"), dir.join("scripts"))
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(dir.join("real-scripts"), dir.join("scripts"))
        }
    }
    let (tmp_a, store_a) = store();
    p.tiles[0].file = "play.rhai".into();
    let slug = store_a.create("Linked", &p).unwrap();
    let dir = store_a.dir(&slug);
    fs::create_dir_all(dir.join("real-scripts")).unwrap();
    fs::write(dir.join("real-scripts/play.rhai"), b"print(1);").unwrap();
    if link_scripts(&dir).is_err() {
        return;
    }
    fs::create_dir_all(themes_dir(&tmp_a)).unwrap();
    fs::write(themes_dir(&tmp_a).join("nord.toml"), b"theme").unwrap();
    let zip_path = tmp_a.path().join("linked.omgui-profile");
    let notices = store_a.export(&slug, &zip_path).unwrap();
    assert!(notices.iter().any(|n| n.contains("play.rhai")), "{notices:?}");
    let (_, store_b) = store();
    let (slug2, _) = store_b.import(&zip_path).unwrap();
    assert_eq!(slug2, "linked");
    assert!(!store_b.dir(&slug2).join("scripts/play.rhai").exists());
}

#[test]
fn export_snapshot_archives_the_live_profile() {
    let (tmp_a, store_a) = store();
    let slug = store_a.create("Disk", &portable_profile("Disk")).unwrap();
    let live = Profile {
        version: 2,
        name: "Live".to_owned(),
        origin: Origin::Local,
        chat_first: true,
        transcript_style: TilePresentation::Detailed,
        composer_style: TilePresentation::Compact,
        sidebar_style: TilePresentation::Detailed,
        show_usage_summary: false,
        show_single_tab: false,
        activity_bar: ActivityBarPlacement::Bottom,
        activity_labels: false,
        compact_sessions: false,
        activity_pins: vec!["terminal".into(), "bar.review".into(), "files".into()],
        appearance: Appearance { theme: ThemeRef(ThemeRef::SYSTEM.to_owned()), overrides: toml::Table::new() },
        layout: Layout::chat_first(),
        bars: vec![],
        buttons: vec![button("hi", "Hi")],
        tiles: vec![],
    };
    let zip_path = tmp_a.path().join("live.omgui-profile");
    let notices = store_a.export_snapshot(&slug, &live, &zip_path).unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    let (_, store_b) = store();
    let (slug2, notices) = store_b.import(&zip_path).unwrap();
    assert_eq!(slug2, "live");
    assert!(notices.is_empty(), "{notices:?}");
    let mut expected = live;
    expected.origin = Origin::Imported;
    assert_eq!(store_b.load(&slug2).unwrap(), expected);
}

fn folder_theme(tmp: &tempfile::TempDir, id: &str, toml: &[u8], fonts: &[(&str, &[u8])]) {
    let folder = themes_dir(tmp).join(id);
    fs::create_dir_all(folder.join("fonts")).unwrap();
    fs::write(folder.join("theme.toml"), toml).unwrap();
    for (name, bytes) in fonts {
        fs::write(folder.join("fonts").join(name), bytes).unwrap();
    }
}

fn archive_names(path: &std::path::Path) -> Vec<String> {
    let archive = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    let mut names: Vec<String> = archive.file_names().map(|n| n.unwrap().into_owned()).collect();
    names.sort();
    names
}

#[test]
fn folder_theme_with_fonts_round_trips() {
    let (tmp_a, store_a) = store();
    let mut p = portable_profile("Folder");
    p.buttons.clear();
    p.bars.clear();
    let slug = store_a.create("Folder", &p).unwrap();
    let theme = b"name = \"Nord\"\nbase = \"dark\"\n";
    folder_theme(&tmp_a, "nord", theme, &[("Nord.TTF", b"nord-font"), ("readme.txt", b"not a font")]);

    let zip_path = tmp_a.path().join("folder.omgui-profile");
    let notices = store_a.export(&slug, &zip_path).unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!(archive_names(&zip_path), ["fonts/Nord.TTF", "profile.toml", "themes/nord.toml"]);

    let (tmp_b, store_b) = store();
    let (slug2, notices) = store_b.import(&zip_path).unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!(fs::read(themes_dir(&tmp_b).join("nord.toml")).unwrap(), theme);
    assert_eq!(store_b.load(&slug2).unwrap().appearance.theme.0, "nord");
    assert_eq!(fs::read(store_b.dir(&slug2).join("fonts/Nord.TTF")).unwrap(), b"nord-font");
}

#[test]
fn folder_theme_font_clashes_rename_the_theme_font() {
    let (tmp_a, store_a) = store();
    let mut p = portable_profile("Clash");
    p.buttons.clear();
    p.bars.clear();
    let slug = store_a.create("Clash", &p).unwrap();
    let fonts = store_a.dir(&slug).join("fonts");
    fs::create_dir_all(&fonts).unwrap();
    fs::write(fonts.join("mine.ttf"), b"profile-font").unwrap();
    fs::write(fonts.join("same.otf"), b"shared-font").unwrap();
    folder_theme(&tmp_a, "nord", b"name = \"Nord\"\n", &[
        ("mine.ttf", b"theme-font"),
        ("same.otf", b"shared-font"),
        ("extra.ttc", b"extra-font"),
    ]);

    let zip_path = tmp_a.path().join("clash.omgui-profile");
    let notices = store_a.export(&slug, &zip_path).unwrap();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("mine.ttf") && notices[0].contains("nord") && notices[0].contains("mine-2.ttf"), "{notices:?}");
    assert_eq!(archive_names(&zip_path), ["fonts/extra.ttc", "fonts/mine-2.ttf", "fonts/mine.ttf", "fonts/same.otf", "profile.toml", "themes/nord.toml"]);

    let (tmp_b, store_b) = store();
    let (slug2, notices) = store_b.import(&zip_path).unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    let imported = store_b.dir(&slug2).join("fonts");
    assert_eq!(fs::read(imported.join("mine.ttf")).unwrap(), b"profile-font");
    assert_eq!(fs::read(imported.join("mine-2.ttf")).unwrap(), b"theme-font");
    assert_eq!(fs::read(imported.join("same.otf")).unwrap(), b"shared-font");
    assert_eq!(fs::read(imported.join("extra.ttc")).unwrap(), b"extra-font");

    let re_zip = tmp_b.path().join("clash-re.omgui-profile");
    let notices = store_b.export(&slug2, &re_zip).unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!(archive_names(&re_zip), ["fonts/extra.ttc", "fonts/mine-2.ttf", "fonts/mine.ttf", "fonts/same.otf", "profile.toml", "themes/nord.toml"]);
}

#[test]
fn folder_theme_font_rename_avoids_taken_names() {
    let (tmp_a, store_a) = store();
    let mut p = portable_profile("Clash2");
    p.buttons.clear();
    p.bars.clear();
    let slug = store_a.create("Clash2", &p).unwrap();
    let fonts = store_a.dir(&slug).join("fonts");
    fs::create_dir_all(&fonts).unwrap();
    fs::write(fonts.join("mine.ttf"), b"profile-font").unwrap();
    fs::write(fonts.join("mine-2.ttf"), b"taken-name").unwrap();
    fs::write(fonts.join("mine-3.ttf"), b"taken-name-3").unwrap();
    folder_theme(&tmp_a, "nord", b"name = \"Nord\"\n", &[("MINE.TTF", b"theme-font")]);

    let zip_path = tmp_a.path().join("clash2.omgui-profile");
    let notices = store_a.export(&slug, &zip_path).unwrap();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("MINE.TTF") && notices[0].contains("MINE-4.TTF"), "{notices:?}");
    assert_eq!(archive_names(&zip_path), ["fonts/MINE-4.TTF", "fonts/mine-2.ttf", "fonts/mine-3.ttf", "fonts/mine.ttf", "profile.toml", "themes/nord.toml"]);
}

#[test]
fn folder_theme_import_respects_an_installed_folder_theme() {
    let (tmp_a, store_a) = store();
    let mut p = portable_profile("FolderDest");
    p.buttons.clear();
    p.bars.clear();
    let slug = store_a.create("FolderDest", &p).unwrap();
    let theme = b"name = \"Nord\"\nbase = \"dark\"\n";
    folder_theme(&tmp_a, "nord", theme, &[]);
    let zip_path = tmp_a.path().join("folderdest.omgui-profile");
    assert!(store_a.export(&slug, &zip_path).unwrap().is_empty());

    let (tmp_b, store_b) = store();
    folder_theme(&tmp_b, "nord", b"folder kept = true\nbase = \"dark\"\n", &[("local.ttf", b"local-font")]);
    let (slug2, notices) = store_b.import(&zip_path).unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!(store_b.load(&slug2).unwrap().appearance.theme.0, "nord-folderdest");
    assert_eq!(fs::read(themes_dir(&tmp_b).join("nord-folderdest.toml")).unwrap(), theme);
    assert_eq!(fs::read(themes_dir(&tmp_b).join("nord/theme.toml")).unwrap(), b"folder kept = true\nbase = \"dark\"\n");
    assert_eq!(fs::read(themes_dir(&tmp_b).join("nord/fonts/local.ttf")).unwrap(), b"local-font");
}

#[test]
fn flat_theme_file_exports_as_before_and_wins_over_a_folder() {
    let (tmp_a, store_a) = store();
    let mut p = portable_profile("Flat");
    p.buttons.clear();
    p.bars.clear();
    let slug = store_a.create("Flat", &p).unwrap();
    fs::create_dir_all(themes_dir(&tmp_a)).unwrap();
    fs::write(themes_dir(&tmp_a).join("nord.toml"), b"flat = true").unwrap();

    let zip_path = tmp_a.path().join("flat.omgui-profile");
    let notices = store_a.export(&slug, &zip_path).unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!(archive_names(&zip_path), ["profile.toml", "themes/nord.toml"]);

    folder_theme(&tmp_a, "nord", b"folder = true", &[("nord.ttf", b"font")]);
    let notices = store_a.export(&slug, &zip_path).unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!(archive_names(&zip_path), ["profile.toml", "themes/nord.toml"]);

    let (tmp_b, store_b) = store();
    let (slug2, _) = store_b.import(&zip_path).unwrap();
    assert_eq!(fs::read(themes_dir(&tmp_b).join("nord.toml")).unwrap(), b"flat = true");
    assert_eq!(store_b.load(&slug2).unwrap().appearance.theme.0, "nord");
}

#[test]
fn builtin_themes_are_never_exported_or_imported() {
    for id in ["dark", "omgui-aurora-glass"] {
        let (tmp_a, store_a) = store();
        let p = Profile {
            name: "Builtin".to_owned(),
            appearance: Appearance { theme: ThemeRef(id.to_owned()), overrides: toml::Table::new() },
            ..Profile::default()
        };
        let slug = store_a.create("Builtin", &p).unwrap();
        fs::create_dir_all(themes_dir(&tmp_a)).unwrap();
        fs::write(themes_dir(&tmp_a).join(format!("{id}.toml")), b"shadow").unwrap();
        let zip_path = tmp_a.path().join("builtin.omgui-profile");
        let notices = store_a.export(&slug, &zip_path).unwrap();
        assert!(notices.is_empty(), "{notices:?}");

        let (tmp_b, store_b) = store();
        let (imported, notices) = store_b.import(&zip_path).unwrap();
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(store_b.load(&imported).unwrap().appearance.theme.0, id);

        let evil_zip = tmp_b.path().join("evil.omgui-profile");
        fs::write(&evil_zip, write_archive(&[
            ("profile.toml", format!("name = \"Shadow\"\nversion = 1\n[theme]\nname = \"{id}\"\n").as_bytes()),
            (&format!("themes/{id}.toml"), b"shadow"),
        ])).unwrap();
        let (imported, notices) = store_b.import(&evil_zip).unwrap();
        assert!(notices.iter().any(|n| n.contains(id)), "{notices:?}");
        assert!(!themes_dir(&tmp_b).exists());
        assert_eq!(store_b.load(&imported).unwrap().appearance.theme.0, id);
    }
}
#[test]
fn folder_theme_with_images_and_icons_round_trips() {
    let (tmp_a, store_a) = store();
    let mut p = portable_profile("Media");
    p.buttons.clear();
    p.bars.clear();
    let slug = store_a.create("Media", &p).unwrap();
    let theme = b"name = \"Nord\"\nbase = \"dark\"\n[window.ground]\nimage = \"images/starfield.jpg\"\n[icon]\nset = \"custom\"\n";
    folder_theme(&tmp_a, "nord", theme, &[]);
    let folder = themes_dir(&tmp_a).join("nord");
    fs::create_dir_all(folder.join("images/sub")).unwrap();
    fs::create_dir_all(folder.join("icons")).unwrap();
    fs::write(folder.join("images/starfield.jpg"), b"image-bytes").unwrap();
    fs::write(folder.join("images/sub/small.png"), b"small").unwrap();
    fs::write(folder.join("icons/check.svg"), b"<svg/>").unwrap();
    fs::write(folder.join("icons/note.txt"), b"notes").unwrap();

    let zip_path = tmp_a.path().join("media.omgui-profile");
    assert!(store_a.export(&slug, &zip_path).unwrap().is_empty());
    let expected = [
        "profile.toml",
        "themes/nord/icons/check.svg",
        "themes/nord/icons/note.txt",
        "themes/nord/images/starfield.jpg",
        "themes/nord/images/sub/small.png",
        "themes/nord/theme.toml",
    ];
    assert_eq!(archive_names(&zip_path), expected);

    let (tmp_b, store_b) = store();
    let (slug2, notices) = store_b.import(&zip_path).unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!(store_b.load(&slug2).unwrap().appearance.theme.0, "nord");
    let installed = themes_dir(&tmp_b).join("nord");
    assert_eq!(fs::read(installed.join("theme.toml")).unwrap(), theme);
    assert_eq!(fs::read(installed.join("images/starfield.jpg")).unwrap(), b"image-bytes");
    assert_eq!(fs::read(installed.join("images/sub/small.png")).unwrap(), b"small");
    assert_eq!(fs::read(installed.join("icons/check.svg")).unwrap(), b"<svg/>");
    assert_eq!(fs::read(installed.join("icons/note.txt")).unwrap(), b"notes");

    let re_zip = tmp_b.path().join("media-re.omgui-profile");
    assert!(store_b.export(&slug2, &re_zip).unwrap().is_empty());
    assert_eq!(archive_names(&re_zip), expected);
}

#[test]
fn folder_theme_chain_round_trips() {
    let (tmp_a, store_a) = store();
    let mut p = portable_profile("Chain");
    p.buttons.clear();
    p.bars.clear();
    let slug = store_a.create("Chain", &p).unwrap();

    let parent = b"name = \"Base Dark\"\nbase = \"dark\"\n[window.ground]\nimage = \"images/base.png\"\n";
    folder_theme(&tmp_a, "base-dark", parent, &[]);
    fs::create_dir_all(themes_dir(&tmp_a).join("base-dark/images")).unwrap();
    fs::write(themes_dir(&tmp_a).join("base-dark/images/base.png"), b"base-img").unwrap();

    let child = b"name = \"Nord\"\nextends = \"base-dark\"\n[icon]\nset = \"custom\"\n";
    folder_theme(&tmp_a, "nord", child, &[]);
    fs::create_dir_all(themes_dir(&tmp_a).join("nord/icons")).unwrap();
    fs::write(themes_dir(&tmp_a).join("nord/icons/check.svg"), b"<svg/>").unwrap();

    let zip_path = tmp_a.path().join("chain.omgui-profile");
    assert!(store_a.export(&slug, &zip_path).unwrap().is_empty());
    assert_eq!(archive_names(&zip_path), [
        "profile.toml",
        "themes/base-dark/images/base.png",
        "themes/base-dark/theme.toml",
        "themes/nord/icons/check.svg",
        "themes/nord/theme.toml",
    ]);

    let (tmp_b, store_b) = store();
    let (slug2, notices) = store_b.import(&zip_path).unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!(store_b.load(&slug2).unwrap().appearance.theme.0, "nord");
    let parent_dir = themes_dir(&tmp_b).join("base-dark");
    assert_eq!(fs::read(parent_dir.join("theme.toml")).unwrap(), parent);
    assert_eq!(fs::read(parent_dir.join("images/base.png")).unwrap(), b"base-img");
    let child_dir = themes_dir(&tmp_b).join("nord");
    assert_eq!(fs::read(child_dir.join("theme.toml")).unwrap(), child);
    assert_eq!(fs::read(child_dir.join("icons/check.svg")).unwrap(), b"<svg/>");
}

#[test]
fn folder_theme_chain_collision_suffixes_and_rewrites() {
    let (tmp_a, store_a) = store();
    let mut p = portable_profile("Portable");
    p.buttons.clear();
    p.bars.clear();
    let slug = store_a.create("Portable", &p).unwrap();
    let parent = b"name = \"Base Dark\"\nbase = \"dark\"\n[window.ground]\nimage = \"images/base.png\"\n";
    folder_theme(&tmp_a, "base-dark", parent, &[]);
    fs::create_dir_all(themes_dir(&tmp_a).join("base-dark/images")).unwrap();
    fs::write(themes_dir(&tmp_a).join("base-dark/images/base.png"), b"base-img").unwrap();
    let child = b"name = \"Nord\"\nextends = \"base-dark\"\n[icon]\nset = \"custom\"\n";
    folder_theme(&tmp_a, "nord", child, &[]);
    fs::create_dir_all(themes_dir(&tmp_a).join("nord/icons")).unwrap();
    fs::write(themes_dir(&tmp_a).join("nord/icons/check.svg"), b"<svg/>").unwrap();
    let zip_path = tmp_a.path().join("collide.omgui-profile");
    assert!(store_a.export(&slug, &zip_path).unwrap().is_empty());

    let (tmp_b, store_b) = store();
    folder_theme(&tmp_b, "nord", b"name = \"Other Nord\"\nbase = \"dark\"\n", &[]);
    folder_theme(&tmp_b, "base-dark", b"name = \"Other Base\"\nbase = \"dark\"\n", &[]);
    fs::write(themes_dir(&tmp_b).join("base-dark/other.png"), b"other").unwrap();

    let (slug2, notices) = store_b.import(&zip_path).unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!(store_b.load(&slug2).unwrap().appearance.theme.0, "nord-portable");
    let themes = themes_dir(&tmp_b);
    let child_dir = themes.join("nord-portable");
    assert_eq!(fs::read(child_dir.join("theme.toml")).unwrap(), b"name = \"Nord\"\nextends = \"base-dark-portable\"\n[icon]\nset = \"custom\"\n");
    assert_eq!(fs::read(child_dir.join("icons/check.svg")).unwrap(), b"<svg/>");
    let parent_dir = themes.join("base-dark-portable");
    assert_eq!(fs::read(parent_dir.join("theme.toml")).unwrap(), parent);
    assert_eq!(fs::read(parent_dir.join("images/base.png")).unwrap(), b"base-img");
    assert_eq!(fs::read(themes.join("nord/theme.toml")).unwrap(), b"name = \"Other Nord\"\nbase = \"dark\"\n");
    assert_eq!(fs::read(themes.join("base-dark/theme.toml")).unwrap(), b"name = \"Other Base\"\nbase = \"dark\"\n");
}

#[test]
fn theme_collision_retargets_only_the_parsed_parent() {
    let (source, exporter) = store();
    let mut profile = portable_profile("Portable");
    profile.buttons.clear();
    profile.bars.clear();
    let slug = exporter.create("Portable", &profile).unwrap();
    let zip = source.path().join("theme.omgui-profile");
    let themes = themes_dir(&source);
    fs::create_dir_all(&themes).unwrap();
    fs::write(themes.join("base-dark.toml"), "base = 'dark'\n").unwrap();

    for (line, expected) in [
        ("  extends='base-dark'", "  extends='base-dark-portable'"),
        (r#""extends" = "base\u002Ddark""#, r#""extends" = "base\u002Ddark-portable""#),
        ("extends = '''base-dark'''", "extends = '''base-dark-portable'''"),
    ] {
        let child = |line: &str| format!("name = 'Nord'\r\n{line} # parent\r\n[nested]\r\nextends='base-dark'");
        fs::write(themes.join("nord.toml"), child(line)).unwrap();
        assert!(exporter.export(&slug, &zip).unwrap().is_empty());

        let (dest, importer) = store();
        let installed = themes_dir(&dest);
        fs::create_dir_all(&installed).unwrap();
        fs::write(installed.join("base-dark.toml"), "base = 'light'\n").unwrap();
        let (imported, notices) = importer.import(&zip).unwrap();
        assert!(notices.is_empty(), "{notices:?}");
        let id = importer.load(&imported).unwrap().appearance.theme.0;
        let text = fs::read_to_string(installed.join(format!("{id}.toml"))).unwrap();
        assert_eq!(text, child(expected));
        let doc: toml::Table = text.parse().unwrap();
        let parent = doc["extends"].as_str().unwrap();
        let inherited = fs::read_to_string(installed.join(format!("{parent}.toml"))).unwrap();
        assert_eq!(inherited, "base = 'dark'\n");
        assert_eq!(fs::read_to_string(installed.join("base-dark.toml")).unwrap(), "base = 'light'\n");
    }
}

#[test]
fn folder_theme_chain_reuses_identical_parents() {
    let (tmp_a, store_a) = store();
    let mut p = portable_profile("Reuse");
    p.buttons.clear();
    p.bars.clear();
    let slug = store_a.create("Reuse", &p).unwrap();
    let parent = b"name = \"Base Dark\"\nbase = \"dark\"\n[window.ground]\nimage = \"images/base.png\"\n";
    folder_theme(&tmp_a, "base-dark", parent, &[]);
    fs::create_dir_all(themes_dir(&tmp_a).join("base-dark/images")).unwrap();
    fs::write(themes_dir(&tmp_a).join("base-dark/images/base.png"), b"base-img").unwrap();
    let child = b"name = \"Nord\"\nextends = \"base-dark\"\n";
    folder_theme(&tmp_a, "nord", child, &[]);
    let zip_path = tmp_a.path().join("reuse.omgui-profile");
    assert!(store_a.export(&slug, &zip_path).unwrap().is_empty());

    let (tmp_b, store_b) = store();
    folder_theme(&tmp_b, "base-dark", parent, &[]);
    fs::create_dir_all(themes_dir(&tmp_b).join("base-dark/images")).unwrap();
    fs::write(themes_dir(&tmp_b).join("base-dark/images/base.png"), b"base-img").unwrap();
    folder_theme(&tmp_b, "nord", b"name = \"Other Nord\"\nbase = \"dark\"\n", &[]);

    let (slug2, notices) = store_b.import(&zip_path).unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!(store_b.load(&slug2).unwrap().appearance.theme.0, "nord-reuse");
    assert_eq!(fs::read(themes_dir(&tmp_b).join("nord-reuse.toml")).unwrap(), child);
    assert!(themes_dir(&tmp_b).join("base-dark/theme.toml").is_file());
}

#[test]
fn old_flat_archive_with_chain_still_imports() {
    let (tmp, store) = store();
    let zip_path = tmp.path().join("old.omgui-profile");
    fs::write(&zip_path, write_archive(&[
        ("profile.toml", b"name = \"Old\"\nversion = 1\n[theme]\nname = \"child\"\n"),
        ("themes/child.toml", b"extends = \"parent\"\n[color]\naccent = \"#ff0000\"\n"),
        ("themes/parent.toml", b"base = \"dark\"\n"),
    ])).unwrap();
    let (slug, notices) = store.import(&zip_path).unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!(store.load(&slug).unwrap().appearance.theme.0, "child");
    let themes = themes_dir(&tmp);
    assert_eq!(fs::read(themes.join("child.toml")).unwrap(), b"extends = \"parent\"\n[color]\naccent = \"#ff0000\"\n");
    assert_eq!(fs::read(themes.join("parent.toml")).unwrap(), b"base = \"dark\"\n");
}
