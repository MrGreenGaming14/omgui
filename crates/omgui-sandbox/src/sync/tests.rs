use super::*;

#[cfg(unix)]
#[tokio::test]
async fn unpack_keeps_git_and_refuses_escapes() {
    let root = tempfile::tempdir().unwrap();
    let (source, workspace) = (root.path().join("source"), root.path().join("ws"));
    for dir in [&source, &workspace] {
        std::fs::create_dir_all(dir.join(".git")).unwrap();
    }
    std::fs::write(source.join(".git/config"), "evil").unwrap();
    std::fs::write(source.join("new.txt"), "new").unwrap();
    std::fs::write(workspace.join(".git/config"), "host").unwrap();
    std::fs::write(workspace.join("stale.txt"), "stale").unwrap();
    let base = manifest(&workspace, LIMITS).unwrap();
    unpack(&workspace, &tar(&source, &["-cf", "-", "./.git", "./new.txt"], &[]).await.unwrap(), &base).await.unwrap();
    assert_eq!(std::fs::read_to_string(workspace.join(".git/config")).unwrap(), "host");
    assert_eq!(std::fs::read_dir(&workspace).unwrap().count(), 2, "new.txt and .git; stale.txt is gone");
    let mut escape = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_mode(0o644);
    header.set_size(3);
    header.as_old_mut().name[..10].copy_from_slice(b"../new.txt");
    header.set_cksum();
    escape.append(&header, &b"new"[..]).unwrap();
    let error = unpack(&workspace, &escape.into_inner().unwrap(), &base).await.unwrap_err();
    assert_eq!(error.code, Errc::InvalidArgument, "{}", error.msg);
    assert!(!root.path().join("new.txt").exists());
}

#[tokio::test]
async fn unpack_stages_only_changed_files_and_keeps_unchanged_ones() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("ws");
    std::fs::create_dir_all(workspace.join("dir")).unwrap();
    std::fs::write(workspace.join("same.txt"), "a").unwrap();
    std::fs::write(workspace.join("dir/same.txt"), "b").unwrap();
    std::fs::write(workspace.join("changed.txt"), "old").unwrap();
    std::fs::write(workspace.join("deleted.txt"), "x").unwrap();
    let base = manifest(&workspace, LIMITS).unwrap();
    let before = std::fs::metadata(workspace.join("same.txt")).unwrap().modified().unwrap();
    let mut archive = tar::Builder::new(Vec::new());
    let mut add = |path: &str, data: &[u8]| {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_mode(0o644);
        header.set_size(data.len() as u64);
        archive.append_data(&mut header, path, data).unwrap();
    };
    add("./same.txt", b"a");
    add("./dir/same.txt", b"b");
    add("./changed.txt", b"new");
    add("./added/new.txt", b"n");
    let archive = archive.into_inner().unwrap();
    let unchanged = unchanged_files(&workspace, &archive).unwrap();
    assert_eq!(unchanged.keys().map(String::as_str).collect::<BTreeSet<_>>(), BTreeSet::from(["dir/same.txt", "same.txt"]));
    let staged: Vec<String> = tar::Archive::new(without(&archive, &unchanged).unwrap().as_slice()).entries().unwrap()
        .map(|entry| String::from_utf8(entry.unwrap().path_bytes().into_owned()).unwrap()).collect();
    assert_eq!(staged, ["changed.txt", "added/new.txt"]);
    unpack(&workspace, &archive, &base).await.unwrap();
    assert_eq!(std::fs::metadata(workspace.join("same.txt")).unwrap().modified().unwrap(), before);
    assert_eq!(std::fs::read_to_string(workspace.join("dir/same.txt")).unwrap(), "b");
    assert_eq!(std::fs::read_to_string(workspace.join("changed.txt")).unwrap(), "new");
    assert_eq!(std::fs::read_to_string(workspace.join("added/new.txt")).unwrap(), "n");
    assert!(!workspace.join("deleted.txt").exists());
}

#[test]
fn apply_touches_only_what_the_sandbox_changed() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("ws");
    std::fs::create_dir_all(workspace.join("dir")).unwrap();
    std::fs::write(workspace.join("same.txt"), "a").unwrap();
    std::fs::write(workspace.join("changed.txt"), "a").unwrap();
    std::fs::write(workspace.join("deleted.txt"), "a").unwrap();
    std::fs::write(workspace.join("dir/inner.txt"), "a").unwrap();
    let base = manifest(&workspace, LIMITS).unwrap();
    std::fs::write(workspace.join("host.txt"), "h").unwrap();

    let staging = root.path().join("staging");
    std::fs::create_dir_all(staging.join("dir")).unwrap();
    std::fs::write(staging.join("same.txt"), "a").unwrap();
    std::fs::write(staging.join("changed.txt"), "bb").unwrap();
    std::fs::write(staging.join("dir/inner.txt"), "a").unwrap();
    std::fs::create_dir_all(staging.join("new")).unwrap();
    std::fs::write(staging.join("new/added.txt"), "n").unwrap();

    let before = std::fs::metadata(workspace.join("same.txt")).unwrap().modified().unwrap();
    apply(&workspace, &staging, &base, &HashMap::new()).unwrap();
    assert_eq!(std::fs::metadata(workspace.join("same.txt")).unwrap().modified().unwrap(), before);
    assert_eq!(std::fs::read_to_string(workspace.join("changed.txt")).unwrap(), "bb");
    assert_eq!(std::fs::read_to_string(workspace.join("new/added.txt")).unwrap(), "n");
    assert!(!workspace.join("deleted.txt").exists());
    assert_eq!(std::fs::read_to_string(workspace.join("host.txt")).unwrap(), "h");
}

#[cfg(unix)]
#[test]
fn copy_back_refuses_a_replaced_workspace_directory() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    let staging = root.path().join("staging");
    let elsewhere = root.path().join("other");
    std::fs::create_dir_all(workspace.join("nested")).unwrap();
    std::fs::create_dir_all(staging.join("nested")).unwrap();
    std::fs::create_dir(&elsewhere).unwrap();
    let baseline = manifest(&workspace, LIMITS).unwrap();
    std::fs::remove_dir(workspace.join("nested")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, workspace.join("nested")).unwrap();
    std::fs::write(staging.join("nested/guest.txt"), b"guest content").unwrap();
    let error = apply(&workspace, &staging, &baseline, &HashMap::new()).unwrap_err();
    assert_eq!(error.code, Errc::Conflict);
    assert!(!elsewhere.join("guest.txt").exists(), "copy-back must not follow the replacement link");
}

#[test]
fn apply_keeps_host_edits_and_reports_them() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("changed.txt"), "a").unwrap();
    let base = manifest(&workspace, LIMITS).unwrap();
    std::fs::write(workspace.join("changed.txt"), "host!").unwrap();

    let staging = root.path().join("staging");
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::write(staging.join("changed.txt"), "sb").unwrap();

    let error = apply(&workspace, &staging, &base, &HashMap::new()).unwrap_err();
    assert_eq!(error.code, Errc::Conflict);
    assert!(error.to_string().contains("changed.txt changed on this machine during the run"), "{error}");
    assert_eq!(std::fs::read_to_string(workspace.join("changed.txt")).unwrap(), "host!");
}

#[test]
fn broad_workspaces_are_refused() {
    let error = refuse_broad(&std::env::temp_dir()).unwrap_err();
    assert!(error.to_string().contains("the temp folder"), "{error}");
    assert!(refuse_broad(tempfile::tempdir().unwrap().path()).is_ok());
    let root = Path::new(if cfg!(windows) { r"C:\" } else { "/" });
    assert!(refuse_broad(root).is_err());
    if let Some(home) = omgui_util::fs::home() {
        let error = refuse_broad(&home).unwrap_err();
        assert!(error.to_string().contains("your home folder"), "{error}");
    }
}

#[test]
fn oversized_workspaces_are_refused() {
    let root = tempfile::tempdir().unwrap();
    for name in ["a", "b", "c"] {
        std::fs::write(root.path().join(name), name).unwrap();
    }
    let error = manifest(root.path(), Limits { files: 2, bytes: u64::MAX }).unwrap_err();
    assert!(error.to_string().contains("holds more than 2 files"), "{error}");
}

#[test]
fn names_are_checked() {
    for bad in [&b".."[..], b"a//b", b"../source", b"/etc/passwd", b"a\\b"] {
        assert!(member_names(bad).is_err(), "{bad:?}");
    }
    assert_eq!(member_names(b"./src/main.rs/").unwrap(), ["src", "main.rs"]);
    for name in ["a:b", "trailing.", "trailing ", "con", "NUL.tar.gz", "lpt9.log", "CON .txt", "COM\u{b9}", "a*b", "GIT~1"] {
        assert!(windows_name_problem(name).is_some(), "{name:?}");
    }
    for name in [".gitignore", "console", "COM0", "COM10", ".git"] {
        assert!(windows_name_problem(name).is_none(), "{name:?}");
    }
    assert_eq!(check_collisions(["a.txt", "A.TXT"].into_iter(), "src").is_err(), cfg!(windows));
    assert_eq!(check_guest_name(".GIT", true).is_err(), cfg!(windows));
    let mut fifo = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Fifo);
    header.set_size(0);
    header.set_path("./fifo").unwrap();
    header.set_cksum();
    fifo.append(&header, std::io::empty()).unwrap();
    assert!(check_archive(&fifo.into_inner().unwrap()).is_err());
}

#[cfg(windows)]
#[test]
fn apply_preserves_case_only_guest_renames_and_contents() {
    let names = |dir: &Path| {
        let mut entries: Vec<String> = std::fs::read_dir(dir).unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort();
        entries
    };

    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("ws_unchanged");
    let staging = root.path().join("st_unchanged");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::write(workspace.join("readme.md"), "unchanged").unwrap();
    let base = manifest(&workspace, LIMITS).unwrap();
    std::fs::write(staging.join("README.md"), "unchanged").unwrap();
    apply(&workspace, &staging, &base, &HashMap::new()).unwrap();
    assert_eq!(names(&workspace), vec!["README.md"]);
    assert_eq!(std::fs::read_to_string(workspace.join("README.md")).unwrap(), "unchanged");

    let workspace = root.path().join("ws_edited");
    let staging = root.path().join("st_edited");
    std::fs::create_dir_all(workspace.join("sub")).unwrap();
    std::fs::create_dir_all(staging.join("Sub")).unwrap();
    std::fs::write(workspace.join("notes.txt"), "before").unwrap();
    std::fs::write(workspace.join("sub/inner.txt"), "inner before").unwrap();
    let base = manifest(&workspace, LIMITS).unwrap();
    std::fs::write(staging.join("Notes.txt"), "after").unwrap();
    std::fs::write(staging.join("Sub/Inner.txt"), "inner after").unwrap();
    apply(&workspace, &staging, &base, &HashMap::new()).unwrap();
    assert_eq!(names(&workspace), vec!["Notes.txt", "Sub"]);
    assert_eq!(names(&workspace.join("Sub")), vec!["Inner.txt"]);
    assert_eq!(std::fs::read_to_string(workspace.join("Notes.txt")).unwrap(), "after");
    assert_eq!(std::fs::read_to_string(workspace.join("Sub/Inner.txt")).unwrap(), "inner after");

    let workspace = root.path().join("ws_conflict");
    let staging = root.path().join("st_conflict");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::write(workspace.join("keep.txt"), "before").unwrap();
    let base = manifest(&workspace, LIMITS).unwrap();
    std::fs::write(workspace.join("keep.txt"), "host edit").unwrap();
    std::fs::write(staging.join("Keep.txt"), "guest edit").unwrap();
    let error = apply(&workspace, &staging, &base, &HashMap::new()).unwrap_err();
    assert_eq!(error.code, Errc::Conflict);
    assert_eq!(names(&workspace), vec!["keep.txt"]);
    assert_eq!(std::fs::read_to_string(workspace.join("keep.txt")).unwrap(), "host edit");
}
