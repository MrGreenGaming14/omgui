//! The macOS helper end to end, and the kernel enforcement it relies on.
#![cfg(target_os = "macos")]

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use omgui_project_files::sandbox;
use rustix::fs::{Mode, OFlags, getpath, open, openat, rename};
use rustix::io::Errno;
use serde_json::{Value, json};

const CHILD_ENV: &str = "OMGUI_FILES_CONFINED_CHILD";

fn helper(request: &Value) -> (bool, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_omgui-files"))
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(request.to_string().as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    (output.status.success(), String::from_utf8(output.stdout).unwrap())
}

fn fixture() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    // Seatbelt matches the kernel's spelling, so tests use the real path behind /var.
    let base = temp.path().canonicalize().unwrap();
    for dir in ["project/docs", "outside"] {
        fs::create_dir_all(base.join(dir)).unwrap();
    }
    fs::write(base.join("project/inside.txt"), "Project text").unwrap();
    fs::write(base.join("project/docs/f.txt"), "Project doc").unwrap();
    fs::write(base.join("outside/secret.txt"), "Outside secret").unwrap();
    symlink(base.join("outside/secret.txt"), base.join("project/out.txt")).unwrap();
    assert!(Command::new("mkfifo").arg(base.join("project/pipe")).status().unwrap().success());
    (temp, base)
}

/// A thread blocked in open(2) until the FIFO gets a reader, which then writes one byte. Opening
/// the FIFO anywhere releases it, so a byte arriving at our own reader shows nothing opened it before.
/// Best effort: the head start usually, but not provably, puts the thread inside open(2) first.
struct BlockedWriter {
    pipe: PathBuf,
    thread: Option<thread::JoinHandle<()>>,
}

impl BlockedWriter {
    fn start(pipe: &Path) -> Self {
        let path = pipe.to_owned();
        let thread = thread::spawn(move || {
            if let Ok(mut file) = OpenOptions::new().write(true).open(path) {
                let _ = file.write_all(b"x");
            }
        });
        thread::sleep(Duration::from_millis(50));
        Self { pipe: pipe.to_owned(), thread: Some(thread) }
    }

    fn still_blocked(mut self) -> bool {
        self.release() == Some(true)
    }

    /// Opens the FIFO to release the writer, joins it and reports whether this reader got its byte.
    fn release(&mut self) -> Option<bool> {
        let thread = self.thread.take()?;
        let nonblocking = OFlags::NONBLOCK.bits() as i32;
        let mut reader = OpenOptions::new().read(true).custom_flags(nonblocking).open(&self.pipe).ok()?;
        thread.join().ok()?;
        let mut byte = [0];
        Some(matches!(reader.read(&mut byte), Ok(1)) && byte == *b"x")
    }
}

impl Drop for BlockedWriter {
    fn drop(&mut self) {
        self.release();
    }
}

#[test]
fn the_helper_lists_previews_and_searches_inside_the_project_only() {
    let (_temp, base) = fixture();
    let root = base.join("project");
    let root = root.to_str().unwrap();
    let writer = BlockedWriter::start(&base.join("project/pipe"));
    let inspect = |segments: &[&str], read: bool| {
        helper(&json!({"op": "inspect", "root": root, "segments": segments, "read": read}))
    };

    let (ok, listing) = inspect(&[], false);
    assert!(ok);
    assert_eq!(serde_json::from_str::<Value>(&listing).unwrap(), json!({"status": "directory", "truncated": false,
        "entries": [{"name": "docs", "kind": "directory"}, {"name": "inside.txt", "kind": "file"}]}));
    assert_eq!(inspect(&["docs", "f.txt"], true), (true, r#"{"status":"text","text":"Project doc"}"#.to_owned()));
    for refused in ["out.txt", "pipe"] {
        assert_eq!(inspect(&[refused], true), (true, r#"{"status":"inaccessible"}"#.to_owned()), "{refused}");
    }
    let (ok, found) = helper(&json!({"op": "search", "root": root, "query": "f.txt"}));
    assert!(ok);
    assert_eq!(serde_json::from_str::<Value>(&found).unwrap()["paths"], json!(["docs/f.txt"]));
    assert!(writer.still_blocked(), "a lookup released the FIFO's writer");

    // /tmp is a link to /private/tmp; a linked root is refused before the helper confines itself.
    assert_eq!(helper(&json!({"op": "inspect", "root": "/tmp", "segments": [], "read": false})),
        (true, r#"{"status":"unavailable"}"#.to_owned()));
    // A request the addon would have refused fails rather than being served.
    assert!(!inspect(&["..", "outside", "secret.txt"], true).0);
}

#[test]
fn the_kernel_refuses_what_the_confined_helper_must_never_open() {
    let (_temp, base) = fixture();
    let pipe = base.join("project/pipe");
    let writer = BlockedWriter::start(&pipe);
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "confined_child", "--nocapture", "--ignored"])
        .env(CHILD_ENV, &base)
        .output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success(), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
    let results: BTreeMap<&str, &str> = stdout.lines()
        .filter_map(|line| line.strip_prefix("confined "))
        .filter_map(|line| line.split_once('='))
        .collect();
    assert_eq!(results, BTreeMap::from([
        ("absolute path outside", "EPERM"),
        ("directory moved outside", "EPERM"),
        ("fifo", "EPERM"),
        ("regular file", "ok"),
        ("symlink to outside", "EPERM"),
    ]));
    assert!(writer.still_blocked(), "opening the FIFO released its writer");
}

/// Confines itself to `project`, then opens with raw syscalls and none of the backend's checks.
#[test]
#[ignore = "runs only as the confined child of the_kernel_refuses_what_the_confined_helper_must_never_open"]
fn confined_child() {
    let Some(base) = std::env::var_os(CHILD_ENV) else { return };
    let base = Path::new(&base);
    let root = open(base.join("project"), OFlags::RDONLY | OFlags::DIRECTORY, Mode::empty()).unwrap();
    let docs = openat(&root, "docs", OFlags::RDONLY | OFlags::DIRECTORY, Mode::empty()).unwrap();
    rename(base.join("project/docs"), base.join("outside/docs")).unwrap();
    sandbox::confine(&getpath(&root).unwrap()).unwrap();

    let read_only = OFlags::RDONLY | OFlags::NONBLOCK;
    let attempts = [
        ("regular file", openat(&root, "inside.txt", read_only, Mode::empty())),
        ("fifo", openat(&root, "pipe", read_only, Mode::empty())),
        ("symlink to outside", openat(&root, "out.txt", read_only, Mode::empty())),
        ("directory moved outside", openat(&docs, "f.txt", read_only, Mode::empty())),
        ("absolute path outside", open(base.join("outside/secret.txt"), read_only, Mode::empty())),
    ];
    for (name, result) in attempts {
        let outcome = match result {
            Ok(fd) => {
                let mut text = String::new();
                File::from(fd).read_to_string(&mut text).unwrap();
                "ok".to_owned()
            }
            Err(Errno::PERM) => "EPERM".to_owned(),
            Err(error) => format!("{error:?}"),
        };
        println!("confined {name}={outcome}");
    }
}
