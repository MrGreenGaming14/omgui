use super::*;

#[test]
fn html_files_open_as_escaped_file_urls() {
    assert_eq!(file_url(Path::new("/home/me/my page#1?.html")), "file:///home/me/my%20page%231%3F.html");
    assert_eq!(file_url(Path::new("C:\\docs\\a.html")), "file:///C:/docs/a.html");
}

#[test]
fn picker_sorts_visible_folders_and_documents() {
    let dir = tempfile::tempdir().unwrap();
    for folder in ["reports", ".hidden"] { std::fs::create_dir(dir.path().join(folder)).unwrap(); }
    for file in ["b.PDF", "a.xlsx", "notes.txt", "reports/q1.docx"] { std::fs::write(dir.path().join(file), b"").unwrap(); }
    let mut s = State::default();
    enter(&mut s, dir.path().to_owned());
    assert_eq!(s.entries.iter().map(|e| e.1.as_str()).collect::<Vec<_>>(), ["reports", "a.xlsx", "b.PDF"]);
    pick(&mut s, Pick::Enter(dir.path().join("reports")));
    assert_eq!(s.dir, dir.path().join("reports"));
    pick(&mut s, Pick::Up);
    for (file, usable) in [("b.PDF", true), ("notes.txt", false)] {
        let path = dir.path().join(file);
        pick(&mut s, Pick::Path(path.display().to_string()));
        assert_eq!(pick(&mut s, Pick::Submit), usable.then_some(path));
    }
}

