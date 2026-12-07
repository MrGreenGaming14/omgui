use crate::client::StubClient;
use crate::proto::ExecRequest;
use omgui_util::error::{Errc, Error, Result, fail};
use omgui_util::exec::NoWindow;
use omgui_util::workload::{Owner, track_tokio};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Read;
use std::path::Path;
use std::process::Stdio;
use std::time::SystemTime;
use tokio::io::AsyncWriteExt;

const PART: usize = 16 << 20;
const ARCHIVE: &str = ".omgui-sandbox-in.tar";
const PACK: &[&str] = &["-cf", "-", "--exclude=./.git", "--exclude=./.omgui-sandbox-out*", "."];

const MAX_FILES: usize = 20_000;
const MAX_BYTES: u64 = 1 << 30;
const STAGING_PREFIX: &str = ".omgui-sandbox-out";

#[derive(Clone, Copy)]
struct Limits { files: usize, bytes: u64 }
const LIMITS: Limits = Limits { files: MAX_FILES, bytes: MAX_BYTES };

/// Host entries as they were when the workspace was copied into the sandbox; keys are '/'-joined relative paths.
#[derive(Clone, Debug, Default)]
pub struct Manifest { files: BTreeMap<String, Stamp>, dirs: BTreeSet<String> }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp { len: u64, modified: Option<SystemTime> }

fn invalid(message: impl Into<String>) -> Error {
    Error::new(Errc::InvalidArgument, format!("isolation: {}", message.into()))
}

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.is_dir() {
        return None;
    }
    Some(Stamp { len: meta.len(), modified: meta.modified().ok() })
}

fn check_name(name: &str) -> Result<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\\') || name.contains('\0') {
        return Err(invalid(format!("invalid directory entry: {name:?}")));
    }
    Ok(())
}

fn windows_name_problem(name: &str) -> Option<&'static str> {
    if name.contains(':') {
        return Some("contains ':' (a drive or stream)");
    }
    if name.chars().any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*')) {
        return Some("contains a character Windows does not allow");
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Some("ends with a dot or a space");
    }
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ').to_uppercase();
    const DEVICES: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];
    let numbered = |prefix: &str| {
        stem.strip_prefix(prefix).is_some_and(|rest| matches!(rest.chars().collect::<Vec<_>>()[..], [c] if matches!(c, '1'..='9' | '¹' | '²' | '³')))
    };
    if DEVICES.contains(&stem.as_str()) || numbered("COM") || numbered("LPT") {
        return Some("is a reserved device name");
    }
    if name.eq_ignore_ascii_case("git~1") {
        return Some("is the short name of .git");
    }
    None
}

fn check_guest_name(name: &str, top: bool) -> Result<()> {
    check_name(name)?;
    if !cfg!(windows) {
        return Ok(());
    }
    if let Some(problem) = windows_name_problem(name) {
        return Err(invalid(format!("guest entry {name:?} can't be copied to Windows: it {problem}")));
    }
    if name.eq_ignore_ascii_case(".git") && !(top && name == ".git") {
        return Err(invalid(format!("guest entry {name:?} can't be copied to Windows: it would replace .git")));
    }
    Ok(())
}

fn check_collisions<'a>(names: impl Iterator<Item = &'a str>, dir: &str) -> Result<()> {
    if !cfg!(windows) {
        return Ok(());
    }
    let mut seen = HashSet::new();
    for name in names {
        if !seen.insert(name.to_lowercase()) {
            return Err(invalid(format!("guest entries of {dir} differ only in case ({name:?}); Windows can't hold both")));
        }
    }
    Ok(())
}

fn member_names(path: &[u8]) -> Result<Vec<String>> {
    let path = std::str::from_utf8(path).map_err(|_| invalid(format!("non-UTF8 workspace path: {}", String::from_utf8_lossy(path))))?;
    let path = path.trim_end_matches('/');
    let path = path.strip_prefix("./").unwrap_or(path);
    if path.is_empty() || path == "." {
        return Ok(Vec::new());
    }
    path.split('/').map(|name| check_name(name).map(|()| name.to_owned())).collect()
}

fn check_archive(archive: &[u8]) -> Result<()> {
    let mut dirs: HashMap<String, BTreeSet<String>> = HashMap::new();
    for entry in tar::Archive::new(archive).entries()? {
        let entry = entry?;
        let names = member_names(&entry.path_bytes())?;
        let wire = names.join("/");
        match entry.header().entry_type() {
            tar::EntryType::Regular | tar::EntryType::Continuous | tar::EntryType::Directory => {}
            tar::EntryType::Link => drop(member_names(&entry.link_name_bytes().unwrap_or_default())?),
            tar::EntryType::Symlink if cfg!(windows) => {
                return Err(invalid(format!("guest symlink {wire} can't be copied to Windows; replace it with a regular file or remove it")));
            }
            tar::EntryType::Symlink => {}
            _ => return Err(invalid(format!("unsupported stub entry: {wire}"))),
        }
        for (depth, name) in names.iter().enumerate() {
            check_guest_name(name, depth == 0)?;
            dirs.entry(names[..depth].join("/")).or_default().insert(name.clone());
        }
    }
    for (dir, names) in &dirs {
        check_collisions(names.iter().map(String::as_str), if dir.is_empty() { "." } else { dir })?;
    }
    Ok(())
}

#[cfg(windows)]
fn check_sendable(dir: &Path, top: bool) -> Result<Vec<String>> {
    let mut git = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if top && name.eq_ignore_ascii_case(".git") {
            git.extend(name.to_str().filter(|name| *name != ".git").map(str::to_owned));
            continue;
        }
        let meta = std::fs::symlink_metadata(entry.path())?;
        if crate::isolation::is_link(&meta) {
            return Err(invalid(format!("{} is a link; links can't be copied to a guest from Windows", entry.path().display())));
        }
        if meta.is_dir() {
            check_sendable(&entry.path(), false)?;
        }
    }
    Ok(git)
}

fn refuse_broad(workspace: &Path) -> Result<()> {
    let ws = omgui_util::fs::canonicalize(workspace)?;
    for (candidate, what) in [
        (omgui_util::fs::home(), "your home folder or one of its parents"),
        (Some(std::env::temp_dir()), "the temp folder or one of its parents"),
    ] {
        let Some(candidate) = candidate else { continue };
        let Ok(candidate) = omgui_util::fs::canonicalize(&candidate) else { continue };
        if candidate.starts_with(&ws) {
            return Err(invalid(format!("{} is {what}; run sandbox_task from a project folder", ws.display())));
        }
    }
    if ws.parent().is_none() {
        return Err(invalid(format!("{} is a drive root; run sandbox_task from a project folder", ws.display())));
    }
    Ok(())
}

fn manifest(root: &Path, limits: Limits) -> Result<Manifest> {
    fn walk(root: &Path, dir: &Path, rel: &str, limits: Limits, out: &mut Manifest, files: &mut usize, bytes: &mut u64) -> Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if rel.is_empty() {
                let is_git = if cfg!(windows) { name.eq_ignore_ascii_case(".git") } else { name == ".git" };
                if is_git || name.starts_with(STAGING_PREFIX) || name == ARCHIVE {
                    continue;
                }
            }
            let child_rel = if rel.is_empty() { name } else { format!("{rel}/{name}") };
            let meta = std::fs::symlink_metadata(entry.path())?;
            if meta.is_dir() {
                out.dirs.insert(child_rel.clone());
                walk(root, &entry.path(), &child_rel, limits, out, files, bytes)?;
            } else {
                *files += 1;
                *bytes += meta.len();
                if *files > limits.files || *bytes > limits.bytes {
                    return Err(invalid(format!("{} holds more than {} files or {} MiB; run sandbox_task from a smaller project folder", root.display(), limits.files, limits.bytes >> 20)));
                }
                out.files.insert(child_rel, Stamp { len: meta.len(), modified: meta.modified().ok() });
            }
        }
        Ok(())
    }
    let mut out = Manifest::default();
    let mut files = 0usize;
    let mut bytes = 0u64;
    walk(root, root, "", limits, &mut out, &mut files, &mut bytes)?;
    Ok(out)
}

async fn tar(dir: &Path, args: &[&str], input: &[u8]) -> Result<Vec<u8>> {
    let mut command = tokio::process::Command::new("tar");
    command.no_window().args(args).current_dir(dir).kill_on_drop(true);
    track_tokio(&mut command, Owner::Job("Sandbox archive".into()))?;
    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let feed = async move { stdin.write_all(input).await };
    let (fed, output) = tokio::join!(feed, child.wait_with_output());
    let output = output?;
    if !output.status.success() {
        return fail(Errc::Io, format!("isolation: tar failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    fed?;
    Ok(output.stdout)
}

pub async fn copy_in(client: &StubClient, workspace: &Path) -> Result<Manifest> {
    refuse_broad(workspace)?;
    let base = manifest(workspace, LIMITS)?;
    #[cfg(windows)]
    let excludes: Vec<String> = check_sendable(workspace, true)?.into_iter().map(|name| format!("--exclude=./{name}")).collect();
    #[cfg(not(windows))]
    let excludes: Vec<String> = Vec::new();
    let args: Vec<&str> = PACK[..PACK.len() - 1].iter().copied().chain(excludes.iter().map(String::as_str)).chain(PACK.last().copied()).collect();
    let archive = tar(workspace, &args, &[]).await?;
    for (index, part) in archive.chunks(PART).enumerate() {
        let redirect = if index == 0 { ">" } else { ">>" };
        client.run(ExecRequest { stdin: Some(part.to_vec()), ..ExecRequest::shell(&format!("cat {redirect} \"$1\""), &[ARCHIVE]) }).await?;
    }
    client.run(ExecRequest::shell(r#"tar -xf "$1" && rm -f "$1""#, &[ARCHIVE])).await.map(drop)?;
    Ok(base)
}

pub async fn copy_out(client: &StubClient, workspace: &Path, base: &Manifest) -> Result<()> {
    let archive = client.run(ExecRequest { argv: ["tar"].iter().chain(PACK).map(|arg| (*arg).to_owned()).collect(), ..ExecRequest::default() }).await?;
    unpack(workspace, &archive, base).await
}

async fn unpack(workspace: &Path, archive: &[u8], base: &Manifest) -> Result<()> {
    check_archive(archive)?;
    let staging = tempfile::Builder::new().prefix(STAGING_PREFIX).tempdir_in(workspace)?;
    tar(staging.path(), &["-xf", "-", "--no-same-owner"], archive).await?;
    apply(workspace, staging.path(), base)
}


fn apply(workspace: &Path, staging: &Path, base: &Manifest) -> Result<()> {
    let returned = manifest(staging, Limits { files: usize::MAX, bytes: u64::MAX })?;
    let mut problems: Vec<String> = Vec::new();
    for (rel, _) in &returned.files {
        let (src, dst) = (staging.join(rel), workspace.join(rel));
        let now = stamp(&dst);
        if same(&src, &dst) {
            continue;
        }
        if now != base.files.get(rel).copied() {
            problems.push(format!("{rel} changed on this machine during the run"));
            continue;
        }
        if let Some(parent) = dst.parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(error) = std::fs::create_dir_all(parent) {
                    problems.push(format!("{rel}: {error}"));
                    continue;
                }
            }
        }
        if let Err(error) = std::fs::rename(&src, &dst) {
            problems.push(format!("{rel}: {error}"));
        }
    }
    for (rel, was) in &base.files {
        if returned.files.contains_key(rel) {
            continue;
        }
        let dst = workspace.join(rel);
        match stamp(&dst) {
            Some(now) if now == *was => {
                if let Err(error) = std::fs::remove_file(&dst) {
                    problems.push(format!("{rel}: {error}"));
                }
            }
            Some(_) => problems.push(format!("{rel} changed on this machine during the run")),
            None => {}
        }
    }
    for rel in &returned.dirs {
        let dst = workspace.join(rel);
        if !dst.exists() {
            if let Err(error) = std::fs::create_dir_all(&dst) {
                problems.push(format!("{rel}: {error}"));
            }
        }
    }
    let mut dropped: Vec<&String> = base.dirs.iter().filter(|rel| !returned.dirs.contains(*rel)).collect();
    dropped.sort_by_key(|rel| std::cmp::Reverse(rel.matches('/').count()));
    for rel in dropped {
        let _ = std::fs::remove_dir(workspace.join(rel));
    }
    if !problems.is_empty() {
        return Err(Error::new(Errc::Conflict, format!("isolation: these sandbox changes were not applied: {}", problems.join("; "))));
    }
    Ok(())
}

fn same(a: &Path, b: &Path) -> bool {
    let (Ok(am), Ok(bm)) = (std::fs::symlink_metadata(a), std::fs::symlink_metadata(b)) else { return false };
    if am.file_type().is_symlink() || bm.file_type().is_symlink() {
        return match (std::fs::read_link(a), std::fs::read_link(b)) {
            (Ok(target_a), Ok(target_b)) => target_a == target_b,
            _ => false,
        };
    }
    if am.len() != bm.len() {
        return false;
    }
    let (Ok(ar), Ok(br)) = (std::fs::File::open(a), std::fs::File::open(b)) else { return false };
    let (mut ar, mut br) = (std::io::BufReader::new(ar), std::io::BufReader::new(br));
    let mut buf_a = [0u8; 64 << 10];
    let mut buf_b = [0u8; 64 << 10];
    let mut remaining = am.len();
    while remaining > 0 {
        let chunk = remaining.min(buf_a.len() as u64) as usize;
        if ar.read_exact(&mut buf_a[..chunk]).is_err() || br.read_exact(&mut buf_b[..chunk]).is_err() {
            return false;
        }
        if buf_a[..chunk] != buf_b[..chunk] {
            return false;
        }
        remaining -= chunk as u64;
    }
    true
}

#[cfg(test)]
mod tests {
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
        let escape = tar(&source, &["-cf", "-", "-P", "--transform=s,^,../,", "./new.txt"], &[]).await.unwrap();
        assert!(unpack(&workspace, &escape, &base).await.is_err() && !root.path().join("new.txt").exists());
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
        apply(&workspace, &staging, &base).unwrap();
        assert_eq!(std::fs::metadata(workspace.join("same.txt")).unwrap().modified().unwrap(), before);
        assert_eq!(std::fs::read_to_string(workspace.join("changed.txt")).unwrap(), "bb");
        assert_eq!(std::fs::read_to_string(workspace.join("new/added.txt")).unwrap(), "n");
        assert!(!workspace.join("deleted.txt").exists());
        assert_eq!(std::fs::read_to_string(workspace.join("host.txt")).unwrap(), "h");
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

        let error = apply(&workspace, &staging, &base).unwrap_err();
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
}
