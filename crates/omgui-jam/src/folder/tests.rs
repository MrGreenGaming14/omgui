use super::*;

fn zip(path: &Path, entries: &[(&str, &str, u32)]) {
    let mut writer = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    for &(name, text, mode) in entries {
        writer.start_file(name, zip::write::SimpleFileOptions::default().unix_permissions(mode)).unwrap();
        writer.write_all(text.as_bytes()).unwrap();
    }
    writer.finish().unwrap();
}

const JAM: &str = "[[node]]\nid = 'a'\nrun = ['check.sh']\noutcomes = ['ok']\n";

#[test]
fn zipped_folder_or_folder_contents_unpack_into_a_named_jam() {
    let dir = tempfile::tempdir().unwrap();
    let jams = dir.path().join("jams");
    let folder = dir.path().join("anything.zip");
    zip(&folder, &[("ci/ci.jam", JAM, 0o644), ("ci/check.sh", "exit 0\n", 0o755), ("ci/agents/fixer.md", "Fix it.\n", 0o644)]);
    assert_eq!(import_zip(&folder, &jams).unwrap(), "ci");
    assert_eq!(std::fs::read_to_string(jams.join("ci/ci.jam")).unwrap(), JAM);
    assert_eq!(std::fs::read_to_string(jams.join("ci/agents/fixer.md")).unwrap(), "Fix it.\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(std::fs::metadata(jams.join("ci/check.sh")).unwrap().permissions().mode() & 0o777, 0o755);
    }
    let contents = dir.path().join("lint.zip");
    zip(&contents, &[("lint.jam", JAM, 0o644), ("child.jam", JAM, 0o644)]);
    assert_eq!(import_zip(&contents, &jams).unwrap(), "lint");
    assert!(jams.join("lint/child.jam").is_file());
    // The same name again is refused, and the first import is untouched.
    let error = import_zip(&contents, &jams).unwrap_err();
    assert!(error.contains("already exists"), "{error}");
    assert!(jams.join("lint/lint.jam").is_file());
}

#[test]
fn archives_without_a_main_jam_or_with_unsafe_paths_leave_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let jams = dir.path().join("jams");
    for (file, entries, message) in [
        ("other.zip", &[("ci/other.jam", JAM, 0o644)][..], "expected <name>/<name>.jam"),
        ("escape.zip", &[("escape/escape.jam", JAM, 0o644), ("../outside.sh", "", 0o644)][..], "not a safe path"),
    ] {
        let path = dir.path().join(file);
        zip(&path, entries);
        let error = import_zip(&path, &jams).unwrap_err();
        assert!(error.contains(message), "{file}: {error}");
    }
    assert!(!dir.path().join("outside.sh").exists());
    assert!(std::fs::read_dir(&jams).map_or(true, |mut entries| entries.next().is_none()));
}

fn saved_graph(folder: &Path) -> Graph {
    fs::create_dir_all(folder).unwrap();
    let entry = folder.join("original.jam");
    fs::write(&entry, JAM).unwrap();
    graph::parse(&entry, "description = 'Saved edit'\n").unwrap()
}

#[test]
fn save_bundle_refuses_existing_configs_in_either_format() {
    let dir = tempfile::tempdir().unwrap();
    let jams = dir.path();
    let graph = saved_graph(&jams.join("original"));
    let standalone = jams.join("flat.toml");
    let folder = jams.join("bundled");
    fs::create_dir(&folder).unwrap();
    let entry = folder.join("bundled.jam");
    fs::write(&standalone, "existing standalone").unwrap();
    fs::write(&entry, "existing bundle").unwrap();

    assert!(save_as(&graph, jams, "flat").is_err());
    assert!(save_as(&graph, jams, "bundled").is_err());
    assert!(!jams.join("flat").exists());
    assert!(!jams.join("bundled.toml").exists());
    assert_eq!(fs::read_to_string(standalone).unwrap(), "existing standalone");
    assert_eq!(fs::read_to_string(entry).unwrap(), "existing bundle");
}

#[test]
fn save_bundle_rejects_entry_asset_collision_and_removes_its_directory() {
    let dir = tempfile::tempdir().unwrap();
    let jams = dir.path();
    let original = jams.join("original");
    let graph = saved_graph(&original);
    let asset = original.join("copied.jam");
    fs::write(&asset, "sibling graph").unwrap();
    let unrelated = jams.join("keep.toml");
    fs::write(&unrelated, "unrelated config").unwrap();

    let error = save_as(&graph, jams, "copied").unwrap_err();
    assert!(error.contains("copied.jam"), "{error}");
    assert!(!jams.join("copied").exists());
    assert_eq!(fs::read_to_string(asset).unwrap(), "sibling graph");
    assert_eq!(fs::read_to_string(&graph.path).unwrap(), JAM);
    assert_eq!(fs::read_to_string(unrelated).unwrap(), "unrelated config");
}

#[cfg(unix)]
#[test]
fn save_bundle_rejects_symlink_assets_and_nested_destinations() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let jams = dir.path();
    let original = jams.join("original");
    let graph = saved_graph(&original);
    let outside = jams.join("outside.txt");
    fs::write(&outside, "not a bundle asset").unwrap();
    symlink(&outside, original.join("external")).unwrap();

    let error = save_as(&graph, jams, "copied").unwrap_err();
    assert!(error.contains("external"), "{error}");
    assert!(!jams.join("copied").exists());
    assert_eq!(fs::read_to_string(&outside).unwrap(), "not a bundle asset");

    let alias = jams.join("alias");
    symlink(&original, &alias).unwrap();
    let error = save_as(&graph, &alias.join("new-root"), "copied").unwrap_err();
    assert!(error.contains("inside its source folder"), "{error}");
    assert!(!original.join("new-root").exists());
}
