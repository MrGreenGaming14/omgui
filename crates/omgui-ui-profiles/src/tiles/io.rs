//! Tile effects and subscriptions that touch processes and files.

use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use iced::Subscription;
use iced::futures::{SinkExt, Stream, stream};
use omgui_tile_api::Event;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};

use crate::script::process;

const TASK_TIMEOUT: Duration = Duration::from_secs(600);
/// Bytes kept of each of a task's stdout and stderr.
const OUTPUT_CAP: usize = 64 * 1024;
/// Largest file `read_file` returns.
const READ_CAP: u64 = 1024 * 1024;
/// Longest `line` event a stream sends; the rest of the line is dropped.
const LINE_CAP: usize = 8192;
const WATCH_EVERY: Duration = Duration::from_secs(1);
const PROFILE_PREFIX: &str = "profile:";

/// Where a tile path points: relative to the project root, or to the profile dir with `profile:`.
/// Absolute paths and `..` are rejected; symlink escapes are caught when the file is opened.
pub(super) fn resolve(path: &str, project: &Path, profile: &Path) -> Result<(PathBuf, PathBuf), String> {
    let (root, rel) = match path.strip_prefix(PROFILE_PREFIX) {
        Some(rel) => (profile, rel),
        None => (project, path),
    };
    let rel = Path::new(rel);
    if rel.as_os_str().is_empty() || !rel.components().all(|part| matches!(part, Component::Normal(_) | Component::CurDir)) {
        return Err(format!("path `{path}` must be relative, without `..`"));
    }
    Ok((root.to_owned(), root.join(rel)))
}

fn inside(root: &Path, path: &Path) -> Result<PathBuf, String> {
    let root = root.canonicalize().map_err(|e| format!("can't resolve {}: {e}", root.display()))?;
    let path = path.canonicalize().map_err(|e| format!("can't resolve {}: {e}", path.display()))?;
    if path.starts_with(&root) { Ok(path) } else { Err(format!("{} escapes {}", path.display(), root.display())) }
}

/// `read_file`: `{ok, text, error}`, at most [`READ_CAP`] bytes of UTF-8.
pub(super) async fn read(root: PathBuf, path: PathBuf) -> Value {
    let result = async {
        let path = inside(&root, &path)?;
        let meta = tokio::fs::metadata(&path).await.map_err(|e| e.to_string())?;
        if meta.len() > READ_CAP { return Err(format!("{} is larger than {READ_CAP} bytes", path.display())) }
        tokio::fs::read_to_string(&path).await.map_err(|e| e.to_string())
    }.await;
    match result {
        Ok(text) => json!({"ok": true, "text": text, "error": null}),
        Err(error) => json!({"ok": false, "text": null, "error": error}),
    }
}

/// `task`: `{ok, code, stdout, stderr}` of `sh -c cmd` in `cwd`, killed after [`TASK_TIMEOUT`].
pub(super) async fn task(cwd: PathBuf, cmd: String) -> Value {
    let mut child = match process::shell(&cwd, &cmd) {
        Ok(child) => child,
        Err(error) => return json!({"ok": false, "code": null, "stdout": "", "stderr": error}),
    };
    let mut stdout = child.stdout().take().expect("piped stdout");
    let mut stderr = child.stderr().take().expect("piped stderr");
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let finished = tokio::time::timeout(TASK_TIMEOUT, async {
        tokio::try_join!(child.inner_mut().wait(), capped(&mut stdout, &mut out), capped(&mut stderr, &mut err))
    }).await;
    let utf8 = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    match finished {
        Ok(Ok((status, (), ()))) => json!({"ok": status.success(), "code": status.code(), "stdout": utf8(&out), "stderr": utf8(&err)}),
        Ok(Err(error)) => json!({"ok": false, "code": null, "stdout": utf8(&out), "stderr": error.to_string()}),
        Err(_) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            let mut stderr = utf8(&err);
            stderr.push_str(&format!("\ntimed out after {} seconds", TASK_TIMEOUT.as_secs()));
            json!({"ok": false, "code": null, "stdout": utf8(&out), "stderr": stderr})
        }
    }
}

/// Drains `input`, keeping its first [`OUTPUT_CAP`] bytes.
async fn capped(mut input: impl AsyncRead + Unpin, kept: &mut Vec<u8>) -> std::io::Result<()> {
    let mut buf = [0; 4096];
    loop {
        let read = input.read(&mut buf).await?;
        if read == 0 { return Ok(()) }
        let room = OUTPUT_CAP.saturating_sub(kept.len());
        kept.extend_from_slice(&buf[..read.min(room)]);
    }
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64)
}

/// A subscription event for an instance (`tab` and its generation), routed back to the host.
pub(super) type Routed = (String, u64, Event);

fn event(kind: &str, id: &str, value: Value) -> Event {
    Event { kind: kind.to_owned(), id: id.to_owned(), value }
}

/// Subscription keys include the instance's `generation`, so a recreated instance gets fresh streams.
pub(super) fn timer(tab: &str, generation: u64, id: &str, ms: u64) -> Subscription<Routed> {
    iced::time::every(Duration::from_millis(ms)).with((tab.to_owned(), generation, id.to_owned()))
        .map(|((tab, generation, id), _)| (tab, generation, event("timer", &id, json!(now_ms()))))
}

/// Polls `path` every second, sending `watch` on the first look and on every change.
pub(super) fn watch(tab: &str, generation: u64, id: &str, root: PathBuf, path: PathBuf) -> Subscription<Routed> {
    Subscription::run_with((tab.to_owned(), generation, id.to_owned(), root, path), |(tab, generation, id, root, path)| {
        let (tab, generation, id, root, path) = (tab.clone(), *generation, id.clone(), root.clone(), path.clone());
        stream::unfold(None, move |last: Option<Value>| {
            let (tab, id, root, path) = (tab.clone(), id.clone(), root.clone(), path.clone());
            async move {
                if last.is_some() { tokio::time::sleep(WATCH_EVERY).await }
                loop {
                    let shown = path.strip_prefix(&root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                    let meta = inside(&root, &path).ok().and_then(|path| std::fs::metadata(path).ok());
                    let modified = meta.as_ref().and_then(|meta| meta.modified().ok())
                        .and_then(|at| at.duration_since(UNIX_EPOCH).ok()).map(|since| since.as_millis() as i64);
                    let value = json!({"path": shown, "exists": meta.is_some(), "modified": modified});
                    if last.as_ref() != Some(&value) {
                        return Some(((tab, generation, event("watch", &id, value.clone())), Some(value)));
                    }
                    tokio::time::sleep(WATCH_EVERY).await;
                }
            }
        })
    })
}

/// Runs `cmd` for as long as the subscription lives: one `line` per stdout line, then `exit`.
/// Dropping the subscription kills the process tree.
pub(super) fn lines(tab: &str, generation: u64, id: &str, cmd: &str, cwd: PathBuf) -> Subscription<Routed> {
    Subscription::run_with((tab.to_owned(), generation, id.to_owned(), cmd.to_owned(), cwd), |(tab, generation, id, cmd, cwd)| {
        stream_lines(tab.clone(), *generation, id.clone(), cmd.clone(), cwd.clone())
    })
}

fn stream_lines(tab: String, generation: u64, id: String, cmd: String, cwd: PathBuf) -> impl Stream<Item = Routed> {
    iced::stream::channel(64, async move |mut out: iced::futures::channel::mpsc::Sender<Routed>| {
        let mut child = match process::shell(&cwd, &cmd) {
            Ok(child) => child,
            Err(error) => {
                let _ = out.send((tab.clone(), generation, event("line", &id, json!(error)))).await;
                let _ = out.send((tab, generation, event("exit", &id, json!(-1)))).await;
                return;
            }
        };
        let mut reader = BufReader::new(child.stdout().take().expect("piped stdout"));
        // Nobody reads stderr; drain it so a chatty process can't block on a full pipe.
        let mut stderr = child.stderr().take().expect("piped stderr");
        tokio::spawn(async move { tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await });
        let mut line = Vec::new();
        while reader.read_until(b'\n', &mut line).await.is_ok_and(|read| read > 0) {
            let end = line.strip_suffix(b"\n").unwrap_or(&line);
            let end = end.strip_suffix(b"\r").unwrap_or(end);
            let text = String::from_utf8_lossy(&end[..end.len().min(LINE_CAP)]).into_owned();
            if out.send((tab.clone(), generation, event("line", &id, json!(text)))).await.is_err() { return }
            line.clear();
        }
        let code = child.wait().await.ok().and_then(|status| status.code()).unwrap_or(-1);
        let _ = out.send((tab, generation, event("exit", &id, json!(code)))).await;
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_stay_relative() {
        let (project, profile) = (Path::new("/p"), Path::new("/prof"));
        assert_eq!(resolve("a/b.txt", project, profile).unwrap().1, Path::new("/p/a/b.txt"));
        assert_eq!(resolve("profile:notes.md", project, profile).unwrap().1, Path::new("/prof/notes.md"));
        for bad in ["/etc/passwd", "../x", "a/../../x", "profile:../x", "", "profile:"] {
            assert!(resolve(bad, project, profile).is_err(), "{bad} is rejected");
        }
    }

    #[cfg(unix)]
    #[test]
    fn reads_are_bounded_and_confined() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("ok.txt"), "hi").unwrap();
        std::fs::write(root.join("big.txt"), vec![b'x'; READ_CAP as usize + 1]).unwrap();
        std::fs::write(dir.path().join("secret"), "no").unwrap();
        std::os::unix::fs::symlink(dir.path().join("secret"), root.join("link")).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let read = |name: &str| runtime.block_on(super::read(root.clone(), root.join(name)));
        assert_eq!(read("ok.txt"), json!({"ok": true, "text": "hi", "error": null}));
        assert_eq!(read("big.txt")["ok"], json!(false));
        assert_eq!(read("link")["ok"], json!(false), "symlink escape");
        assert_eq!(read("missing")["ok"], json!(false));
    }

    #[cfg(unix)]
    #[test]
    fn task_reports_code_and_caps_output() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let value = runtime.block_on(task(std::env::temp_dir(), "echo out; echo err >&2; exit 3".into()));
        assert_eq!(value, json!({"ok": false, "code": 3, "stdout": "out\n", "stderr": "err\n"}));
        let value = runtime.block_on(task(std::env::temp_dir(), format!("head -c {} /dev/zero", OUTPUT_CAP * 2)));
        assert_eq!(value["stdout"].as_str().unwrap().len(), OUTPUT_CAP);
        assert_eq!(value["ok"], json!(true));
    }
}
