use super::*;
use iced::widget::span;

fn texts_and_links(spans: &[Span<'_, Uri>]) -> Vec<(String, bool)> {
    spans.iter().map(|span| (span.text.to_string(), span.link.is_some())).collect()
}

#[test]
fn only_existing_files_inside_the_folder_link() {
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.txt"), "x").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path().join("secret.txt"), root.join("escape.txt")).unwrap();
    let outside_path = outside.path().join("secret.txt").display().to_string();
    let text = format!("See src/main.rs:12:3, missing.rs, src, escape.txt and {outside_path}.");
    let spans = link_spans(&[span(text.clone())], root, Color::BLACK); // lint:allow
    assert_eq!(texts_and_links(&spans), [
        ("See ".to_owned(), false),
        ("src/main.rs:12:3".to_owned(), true),
        (format!(", missing.rs, src, escape.txt and {outside_path}."), false),
    ]);
    let file = super::file(spans[1].link.as_ref().unwrap()).unwrap().unwrap();
    assert_eq!(file, FileRef { path: omgui_util::fs::canonicalize(root.join("src/main.rs")).unwrap(), line: Some(12), column: Some(3) });
}

#[test]
fn markdown_destinations_resolve_against_the_clicked_sessions_folder() {
    let dir = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    for folder in [&dir, &other] {
        std::fs::write(folder.path().join("release notes"), "x").unwrap();
    }
    let uri = "release%20notes:12:3";
    let open = |root| destination(uri, root).unwrap();
    for folder in [&dir, &other] {
        let path = omgui_util::fs::canonicalize(folder.path().join("release notes")).unwrap();
        assert_eq!(open(Some(folder.path())).unwrap(), (FileRef { path, line: Some(12), column: Some(3) }, true));
    }
    let inside = dir.path().join("release notes");
    let absolute = inside.to_str().unwrap();
    let slash_path = absolute.replace('\\', "/");
    let url = format!("file://{}{slash_path}", if cfg!(windows) { "/" } else { "" }).replace(' ', "%20");
    for link in [absolute, url.as_str()] {
        assert!(destination(link, Some(dir.path())).unwrap().unwrap().1, "{link}");
        assert!(!destination(link, Some(other.path())).unwrap().unwrap().1, "external explicit links are in-app only");
    }
    #[cfg(windows)]
    {
        // A different directory spelling exercises the same containment
        // check as an 8.3 alias, without relying on short-name generation.
        let root = omgui_util::fs::canonicalize(dir.path()).unwrap();
        let name = root.file_name().unwrap().to_str().unwrap();
        let alias = root.with_file_name(name.to_ascii_uppercase()).join("release notes");
        let canonical = omgui_util::fs::canonicalize(&inside).unwrap();
        assert_eq!(
            destination(alias.to_str().unwrap(), Some(dir.path())).unwrap().unwrap(),
            (FileRef { path: canonical, line: None, column: None }, true)
        );
    }
    assert!(open(None).is_err());
    assert!(destination("../release%20notes", Some(dir.path())).unwrap().is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(other.path().join("release notes"), dir.path().join("escape")).unwrap();
        assert!(destination("escape", Some(dir.path())).unwrap().is_err());
        std::fs::create_dir_all(dir.path().join("nested/child")).unwrap();
        std::fs::write(dir.path().join("nested/release notes"), "nested").unwrap();
        std::os::unix::fs::symlink(dir.path().join("nested/child"), dir.path().join("alias")).unwrap();
        assert_eq!(destination("alias/../release%20notes", Some(dir.path())).unwrap().unwrap().0.path,
            omgui_util::fs::canonicalize(dir.path().join("nested/release notes")).unwrap());
    }
    for link in ["https://example.com", "file://example.com/share/file", "//host/share/file", "#section"] {
        assert!(destination(link, Some(dir.path())).is_none(), "{link}");
    }
    let forged = format!("{SCHEME}{:016x}/0", table().nonce.wrapping_add(1));
    assert!(destination(&forged, Some(dir.path())).is_none());
    std::fs::remove_file(inside).unwrap();
    assert!(open(Some(dir.path())).is_err());
}

#[test]
fn explicit_file_links_name_absolute_local_paths_only() {
    let file = |path: String, line, column| Some(FileRef { path: path.into(), line, column });
    // `/x` is absolute on Unix only; Windows needs a drive.
    let (root, url_root) = if cfg!(windows) { ("C:/", "/C:/") } else { ("/", "/") };
    assert_eq!(explicit_file(&format!("file://{url_root}home/me/new%20findings.pptx")), file(format!("{root}home/me/new findings.pptx"), None, None));
    assert_eq!(explicit_file(&format!("file://localhost{url_root}srv/a.rs:3:2")), file(format!("{root}srv/a.rs"), Some(3), Some(2)));
    assert_eq!(explicit_file(&format!("{root}etc/hosts")), file(format!("{root}etc/hosts"), None, None));
    for refused in ["notes.md", "file:////host/share/a.txt", "//host/share/a.txt", "https://example.com/a.txt", "file:///bad%zz"] {
        assert_eq!(explicit_file(refused), None, "{refused}");
    }
}

#[test]
fn local_images_refuse_network_and_outside_targets_and_recheck_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("session");
    std::fs::create_dir(&root).unwrap();
    let image = root.join("plot final.WEBP");
    let outside = dir.path().join("outside.png");
    let html = root.join("unsafe.html");
    for file in [&image, &outside, &html] { std::fs::write(file, b"fixture").unwrap(); }
    std::fs::create_dir(root.join("folder.png")).unwrap();

    let resolve = |uri| image_path(uri).and_then(|path| image_file(&root, &path));
    let expected = omgui_util::fs::canonicalize(&image).unwrap();
    assert_eq!(resolve("plot%20final.WEBP").unwrap().path, expected);
    assert_eq!(resolve(image.to_str().unwrap()).unwrap().path, expected);
    for refused in [
        outside.to_str().unwrap(), "%2e%2e/outside.png", "folder.png", "unsafe.html",
        "https://example.test/plot.png", "file://example.test/plot.png", "%2F%2Fhost/plot.png",
        "C:plot.png", "plot.png:15", "plot%00.png",
    ] {
        assert!(resolve(refused).is_none(), "{refused}");
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let alias = root.join("alias.png");
        symlink(&image, &alias).unwrap();
        assert_eq!(resolve("alias.png").unwrap().path, expected);
        std::fs::remove_file(&alias).unwrap();
        symlink(&outside, &alias).unwrap();
        assert!(resolve("alias.png").is_none(), "a replaced alias cannot open an outside image");
        std::fs::remove_file(&alias).unwrap();
        symlink(&html, &alias).unwrap();
        assert!(resolve("alias.png").is_none(), "an image alias cannot open active content");
    }
    std::fs::remove_file(&image).unwrap();
    assert!(resolve("plot%20final.WEBP").is_none());
}
