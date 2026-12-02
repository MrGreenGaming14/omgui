use omgui_settings::app::{Appearance, Bar, Button, Layout, Origin, Place, Profile, ProfileStore, ThemeRef};
use omgui_util::error::Errc;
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
        version: 1,
        name: name.to_owned(),
        origin: Origin::Local,
        appearance: Appearance { theme: ThemeRef("nord".to_owned()), overrides: toml::Table::new() },
        layout: Layout::default(),
        bars: vec![Bar { id: "main".to_owned(), place: Place::Topbar, buttons: vec!["run".to_owned()] }],
        buttons: vec![
            Button { id: "run".to_owned(), label: "Run".to_owned(), icon: None, tooltip: None, keys: None, icon_only: false, steps: vec![], script: None, file: Some(PathBuf::from("play.rhai")) },
            Button { id: "deep".to_owned(), label: "Deep".to_owned(), icon: None, tooltip: None, keys: None, icon_only: false, steps: vec![], script: None, file: Some(PathBuf::from("sub/helper.rhai")) },
        ],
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

fn write_archive_owned(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        for (name, bytes) in entries {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }
    buf.into_inner()
}

#[test]
fn export_import_round_trips_profile_fonts_and_scripts() {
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
    assert_eq!(fs::read(imported_dir.join("scripts/play.rhai")).unwrap(), b"notify(\"play\");");
    assert_eq!(fs::read(imported_dir.join("scripts/sub/helper.rhai")).unwrap(), b"fn helper() {}");
    assert_eq!(fs::read(imported_dir.join("fonts/code.ttf")).unwrap(), b"font-bytes");
    assert_eq!(fs::read(imported_dir.join("fonts/sub/heading.otf")).unwrap(), b"heading-bytes");
    assert_eq!(fs::read(themes_dir(&tmp_b).join("nord.toml")).unwrap(), b"theme = \"nord\"");
    assert_eq!(store_b.load(&imported_slug).unwrap().appearance.theme.0, "nord");
}

#[test]
fn import_rejects_unsafe_entries_and_writes_nothing() {
    let (tmp, store) = store();
    let zip_path = tmp.path().join("evil.omgui-profile");
    fs::write(&zip_path, write_archive(&[
        ("profile.toml", b"name = \"X\"\nversion = 1\n"),
        ("../evil", b"boom"),
        ("/abs", b"nope"),
        ("a\\b", b"backslash"),
    ])).unwrap();
    assert!(store.import(&zip_path).is_err());
    assert!(!store.dir("x").exists());
    assert_eq!(profile_entries(&tmp), 0);
    assert!(!themes_dir(&tmp).exists());
}

#[test]
fn import_rejects_case_colliding_entries() {
    let (tmp, store) = store();
    let zip_path = tmp.path().join("case.omgui-profile");
    fs::write(&zip_path, write_archive(&[
        ("profile.toml", b"name = \"X\"\nversion = 1\n"),
        ("scripts/A.rhai", b"a"),
        ("scripts/a.rhai", b"a"),
    ])).unwrap();
    assert!(store.import(&zip_path).is_err());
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
fn import_theme_clash_renames_theme_and_rewrites_reference() {
    let (tmp, store) = store();
    fs::create_dir_all(themes_dir(&tmp)).unwrap();
    fs::write(themes_dir(&tmp).join("nord.toml"), b"existing-theme").unwrap();
    fs::write(themes_dir(&tmp).join("nord-portable.toml"), b"occupied").unwrap();
    let zip_path = tmp.path().join("clash.omgui-profile");
    fs::write(&zip_path, write_archive(&[
        ("profile.toml", b"name = \"Portable\"\nversion = 1\n[theme]\nname = \"nord\"\n"),
        ("themes/nord.toml", b"new-theme"),
    ])).unwrap();
    let (slug, notices) = store.import(&zip_path).unwrap();
    assert_eq!(slug, "portable");
    assert!(notices.is_empty(), "expected no notices, got {notices:?}");
    let profile = store.load(&slug).unwrap();
    assert_eq!(profile.appearance.theme.0, "nord-portable-2");
    assert_eq!(fs::read(themes_dir(&tmp).join("nord.toml")).unwrap(), b"existing-theme");
    assert_eq!(fs::read(themes_dir(&tmp).join("nord-portable.toml")).unwrap(), b"occupied");
    assert_eq!(fs::read(themes_dir(&tmp).join("nord-portable-2.toml")).unwrap(), b"new-theme");
}

#[test]
fn import_theme_with_identical_bytes_is_reused() {
    let (tmp, store) = store();
    fs::create_dir_all(themes_dir(&tmp)).unwrap();
    fs::write(themes_dir(&tmp).join("nord.toml"), b"same").unwrap();
    let zip_path = tmp.path().join("reuse.omgui-profile");
    fs::write(&zip_path, write_archive(&[
        ("profile.toml", b"name = \"Portable\"\nversion = 1\n[theme]\nname = \"nord\"\n"),
        ("themes/nord.toml", b"same"),
    ])).unwrap();
    let (slug, notices) = store.import(&zip_path).unwrap();
    assert_eq!(slug, "portable");
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!(store.load(&slug).unwrap().appearance.theme.0, "nord");
    assert_eq!(fs::read_dir(themes_dir(&tmp)).unwrap().count(), 1);
}

#[test]
fn import_rejects_too_many_entries() {
    let (tmp, store) = store();
    let mut entries: Vec<(String, Vec<u8>)> = vec![("profile.toml".to_owned(), b"name = \"Many\"\nversion = 1\n".to_vec())];
    for i in 0..501 {
        entries.push((format!("scripts/s{i}.rhai"), Vec::new()));
    }
    let zip_path = tmp.path().join("many.omgui-profile");
    fs::write(&zip_path, write_archive_owned(&entries)).unwrap();
    assert!(matches!(store.import(&zip_path), Err(e) if e.code == Errc::Rejected));
    assert_eq!(profile_entries(&tmp), 0);
}

#[test]
fn import_rejects_oversized_archive() {
    let (tmp, store) = store();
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
fn export_skips_missing_scripts_with_warnings() {
    let (tmp_a, store_a) = store();
    let mut p = portable_profile("Warny");
    p.buttons = vec![
        Button { id: "present".to_owned(), label: "Present".to_owned(), icon: None, tooltip: None, keys: None, icon_only: false, steps: vec![], script: None, file: Some(PathBuf::from("present.rhai")) },
        Button { id: "gone".to_owned(), label: "Gone".to_owned(), icon: None, tooltip: None, keys: None, icon_only: false, steps: vec![], script: None, file: Some(PathBuf::from("gone.rhai")) },
    ];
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
}

#[test]
fn export_snapshot_archives_the_live_profile() {
    let (tmp_a, store_a) = store();
    let slug = store_a.create("Disk", &portable_profile("Disk")).unwrap();
    let live = Profile {
        version: 1,
        name: "Live".to_owned(),
        origin: Origin::Local,
        appearance: Appearance { theme: ThemeRef(ThemeRef::SYSTEM.to_owned()), overrides: toml::Table::new() },
        layout: Layout::default(),
        bars: vec![],
        buttons: vec![Button { id: "hi".to_owned(), label: "Hi".to_owned(), icon: None, tooltip: None, keys: None, icon_only: false, steps: vec!["notify(\"hi\")".to_owned()], script: None, file: None }],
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

#[test]
fn import_rejects_symlink_entries() {
    let (tmp, store) = store();
    let zip_path = tmp.path().join("ln.omgui-profile");
    let mut buf = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        zip.start_file("profile.toml", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(b"name = \"Link\"\nversion = 1\n").unwrap();
        zip.add_symlink("scripts/ln.rhai", "play.rhai", zip::write::SimpleFileOptions::default()).unwrap();
        zip.finish().unwrap();
    }
    fs::write(&zip_path, buf.into_inner()).unwrap();
    assert!(store.import(&zip_path).is_err());
    assert_eq!(profile_entries(&tmp), 0);
}

#[test]
fn builtin_themes_are_never_exported_or_imported() {
    let (tmp_a, store_a) = store();
    let p = Profile {
        version: 1,
        name: "Builtin".to_owned(),
        origin: Origin::Local,
        appearance: Appearance { theme: ThemeRef("dark".to_owned()), overrides: toml::Table::new() },
        layout: Layout::default(),
        bars: vec![],
        buttons: vec![],
    };
    let slug = store_a.create("Builtin", &p).unwrap();
    fs::create_dir_all(themes_dir(&tmp_a)).unwrap();
    fs::write(themes_dir(&tmp_a).join("dark.toml"), b"shadow").unwrap();
    let zip_path = tmp_a.path().join("builtin.omgui-profile");
    let notices = store_a.export(&slug, &zip_path).unwrap();
    assert!(notices.is_empty(), "{notices:?}");

    let (tmp_b, store_b) = store();
    let evil_zip = tmp_b.path().join("evil.omgui-profile");
    fs::write(&evil_zip, write_archive(&[
        ("profile.toml", b"name = \"Dark\"\nversion = 1\n[theme]\nname = \"dark\"\n"),
        ("themes/dark.toml", b"shadow"),
    ])).unwrap();
    let (slug2, notices) = store_b.import(&evil_zip).unwrap();
    assert_eq!(slug2, "dark");
    assert!(notices.iter().any(|n| n.contains("dark")), "{notices:?}");
    assert!(!themes_dir(&tmp_b).exists());
    assert_eq!(store_b.load(&slug2).unwrap().appearance.theme.0, "dark");
}

#[test]
fn import_rejects_windows_reserved_basename_with_extension() {
    let (tmp, store) = store();
    let zip_path = tmp.path().join("reserved.omgui-profile");
    fs::write(&zip_path, write_archive(&[
        ("profile.toml", b"name = \"X\"\nversion = 1\n"),
        ("scripts/CON.rhai", b"print(1);"),
        ("themes/LPT1.toml", b"theme"),
    ])).unwrap();
    assert!(store.import(&zip_path).is_err());
    assert_eq!(profile_entries(&tmp), 0);
    assert!(!themes_dir(&tmp).exists());
}

#[test]
fn export_overwrites_existing_destination() {
    let (tmp_a, store_a) = store();
    let slug = store_a.create("Portable", &portable_profile("Portable")).unwrap();
    fs::create_dir_all(store_a.dir(&slug).join("scripts/sub")).unwrap();
    fs::write(store_a.dir(&slug).join("scripts/play.rhai"), b"notify(\"play\");").unwrap();
    fs::write(store_a.dir(&slug).join("scripts/sub/helper.rhai"), b"fn helper() {}").unwrap();
    fs::create_dir_all(themes_dir(&tmp_a)).unwrap();
    fs::write(themes_dir(&tmp_a).join("nord.toml"), b"theme").unwrap();
    let zip_path = tmp_a.path().join("portable.omgui-profile");
    fs::write(&zip_path, b"old garbage").unwrap();
    let notices = store_a.export(&slug, &zip_path).unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    let (_, store_b) = store();
    let (slug2, _) = store_b.import(&zip_path).unwrap();
    assert_eq!(slug2, "portable");
}

#[test]
fn export_skips_symlink_roots_with_warnings() {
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
    let slug = store_a.create("Linked", &portable_profile("Linked")).unwrap();
    let dir = store_a.dir(&slug);
    fs::create_dir_all(dir.join("real-scripts")).unwrap();
    fs::write(dir.join("real-scripts/play.rhai"), b"print(1);").unwrap();
    if link_scripts(&dir).is_err() {
        return; // symlinks unavailable (e.g. without privileges)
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
fn import_theme_target_not_regular_is_conflict_not_overwrite() {
    let (tmp, store) = store();
    fs::create_dir_all(themes_dir(&tmp).join("nord.toml")).unwrap();
    let zip_path = tmp.path().join("dir-theme.omgui-profile");
    fs::write(&zip_path, write_archive(&[
        ("profile.toml", b"name = \"Portable\"\nversion = 1\n[theme]\nname = \"nord\"\n"),
        ("themes/nord.toml", b"new-theme"),
    ])).unwrap();
    let (slug, notices) = store.import(&zip_path).unwrap();
    assert_eq!(slug, "portable");
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!(store.load(&slug).unwrap().appearance.theme.0, "nord-portable");
    assert!(themes_dir(&tmp).join("nord.toml").is_dir());
    assert_eq!(fs::read(themes_dir(&tmp).join("nord-portable.toml")).unwrap(), b"new-theme");
}
