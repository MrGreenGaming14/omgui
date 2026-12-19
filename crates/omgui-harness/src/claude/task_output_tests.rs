#![cfg(unix)]

use super::*;
use std::io::Write;

#[test]
fn shell_tail_bounds_reads_and_handles_utf8_and_rotated_files() {
    let core = tempfile::tempdir().unwrap();
    let core = core.path().canonicalize().unwrap();
    let path = core.join("task.output");
    let mut data = b"old header\n".to_vec();
    data.extend_from_slice("€".as_bytes());
    data.extend(std::iter::repeat_n(b'x', LIMIT - 2));
    std::fs::write(&path, &data).unwrap();
    let tail = read_contained(&path, false, None).unwrap().text;
    assert_eq!(tail.len(), LIMIT - 2);
    assert!(tail.chars().all(|ch| ch == 'x'));

    std::fs::write(&path, b"new run \xe2\x82").unwrap();
    let bumped = read_contained(&path, false, None).unwrap();
    assert_eq!(bumped.text, "new run ");
    assert_eq!(read_contained(&path, true, None).unwrap().text, "new run �");
    std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(b"\xac\n").unwrap();
    let completed = read_contained(&path, false, Some(&bumped.cursor)).unwrap();
    assert!(completed.append);
    assert_eq!(completed.text, "€\n");
    let rotated = core.join("rotated.output");
    std::fs::write(&rotated, b"replacement").unwrap();
    std::fs::rename(&rotated, &path).unwrap();
    let replacement = read_contained(&path, false, Some(&completed.cursor)).unwrap();
    assert!(!replacement.append);
    assert_eq!(replacement.text, "replacement");
    std::fs::write(&path, b"short").unwrap();
    let shrunk = read_contained(&path, false, Some(&replacement.cursor)).unwrap();
    assert!(!shrunk.append);
    assert_eq!(shrunk.text, "short");
}

#[test]
fn shell_tail_resolves_relative_overrides_and_project_aliases() {
    let temp = tempfile::tempdir().unwrap();
    let config = SessionConfig { cwd: temp.path().to_owned(), env: [("CLAUDE_CODE_TMPDIR".into(), " logs ".into())].into(), ..Default::default() };
    let root = Root::discover(&config).unwrap();
    let tasks = root.directory.join("alternate-project").join("s-1").join("tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::write(tasks.join("job.output"), "hello\n").unwrap();
    assert_eq!(root.read("s-1", "job", false, None).unwrap().text, "hello\n");
    let duplicate = root.directory.join("another-project/s-1/tasks");
    std::fs::create_dir_all(&duplicate).unwrap();
    std::fs::write(duplicate.join("job.output"), "another job").unwrap();
    assert_eq!(root.read("s-1", "job", false, None).unwrap_err().kind(), io::ErrorKind::InvalidData);
    assert_eq!(root.read("..", "job", false, None).unwrap_err().kind(), io::ErrorKind::InvalidInput);
}
