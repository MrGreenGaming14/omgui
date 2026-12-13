use omgui_util::error::{Errc, Error, Result, fail};
use omgui_util::exec::NoWindow;
use omgui_util::workload::{Owner, track};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn error(message: impl Into<String>) -> Error {
    Error::new(Errc::Io, format!("isolation: {}", message.into()))
}

fn output(cmd: &mut Command) -> Result<Vec<u8>> {
    let out = track(cmd, Owner::Job("Sandbox checkout".into()))?.output()?;
    checked_output(cmd, out)
}

fn checkout_output(cmd: &mut Command) -> Result<Vec<u8>> {
    let out = cmd.output()?;
    checked_output(cmd, out)
}

fn checked_output(cmd: &Command, out: std::process::Output) -> Result<Vec<u8>> {
    if !out.status.success() {
        let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy()).collect();
        return Err(error(format!("{} {}: {}", cmd.get_program().to_string_lossy(), args.join(" "), String::from_utf8_lossy(&out.stderr).trim())));
    }
    Ok(out.stdout)
}

fn git(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    for key in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES"] {
        cmd.env_remove(key);
    }
    cmd.no_window().current_dir(dir);
    cmd
}

fn toplevel(dir: &Path) -> Result<PathBuf> {
    let out = output(git(dir).args(["rev-parse", "--show-toplevel"]))?;
    Ok(omgui_util::fs::canonicalize(String::from_utf8_lossy(&out).trim_end())?)
}

pub(crate) fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

struct Backend {
    name: &'static str,
    create: fn(repo: &Path, name: &str) -> Result<PathBuf>,
    remove: fn(repo: &Path, name: &str, checkout: &Path) -> Result<()>,
}

const WORKTREE: Backend = Backend {
    name: "git worktree",
    create: |repo, name| {
        let dst = std::env::temp_dir().join(name);
        output(git(repo).args(["worktree", "add", "--detach", "--"]).arg(&dst).arg("HEAD")).map(|_| dst)
    },
    remove: |repo, _, checkout| checkout_output(git(repo).args(["worktree", "remove", "--force", "--"]).arg(checkout)).map(drop),
};

const CLONE: Backend = Backend {
    name: "git clone",
    create: |repo, name| {
        let dst = std::env::temp_dir().join(name);
        output(git(&std::env::temp_dir()).args(["clone", "--no-hardlinks", "--"]).arg(repo).arg(&dst)).map(|_| dst)
    },
    remove: |_, _, checkout| Ok(fs::remove_dir_all(checkout)?),
};

#[cfg(all(feature = "ovnfs", unix))]
struct Ovnfs {
    binary: PathBuf,
    scratch: Option<tempfile::TempDir>,
    mount: PathBuf,
    state: PathBuf,
    repo: PathBuf,
    checkout: Option<String>,
    started: bool,
}

#[cfg(all(feature = "ovnfs", unix))]
impl Ovnfs {
    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.binary);
        cmd.current_dir(&self.repo)
            .env("OVNFS_STATE", &self.state)
            .env("OVNFS_MOUNT", &self.mount)
            .env("OVNFS_GIT_REMOTES", "0")
            .env("OVNFS_GIT_HOOKS", "0");
        cmd
    }

    fn open(binary: PathBuf, repo: &Path, name: &str) -> Result<(Self, PathBuf)> {
        let scratch = tempfile::Builder::new().prefix("omgui-ovnfs-").tempdir()?;
        let directory = omgui_util::fs::canonicalize(scratch.path())?;
        let mount = directory.join("mount");
        let state = directory.join("state");
        fs::create_dir(&mount)?;
        let before = native_id(&mount)?;
        // Use a private daemon: the stock one can install Git remotes in the source
        // or link to its hooks. Neither is appropriate for an isolated task.
        let mut daemon = Self { binary, scratch: Some(scratch), mount, state, repo: repo.into(), checkout: None, started: true };
        checkout_output(daemon.command().arg("start"))?;
        daemon.checkout = Some(name.to_owned());
        // Match Git worktree isolation: ignored files, often credentials, stay outside.
        let stdout = checkout_output(daemon.command().args(["new", "--name", name, "--rule", "hidden ignored & !tracked"]))?;
        let path = Path::new(std::str::from_utf8(&stdout).map_err(|_| error("ovnfs returned a non-UTF-8 path"))?.trim());
        let root = omgui_util::fs::canonicalize(path)?;
        let expected = omgui_util::fs::canonicalize(&daemon.mount)?.join(name);
        if !path.is_absolute() || root != expected || root.starts_with(repo) || native_id(&daemon.mount)? == before || toplevel(&root)? != root {
            return Err(error("ovnfs did not return a private mounted Git checkout"));
        }
        let git_dir = output(git(&root).args(["rev-parse", "--absolute-git-dir"]))?;
        let git_dir = omgui_util::fs::canonicalize(String::from_utf8_lossy(&git_dir).trim_end())?;
        if !git_dir.starts_with(directory) {
            return Err(error("ovnfs checkout does not have private Git metadata"));
        }
        Ok((daemon, root))
    }

    fn close(&mut self) -> Result<()> {
        let removed = self.checkout.take().map_or(Ok(()), |name| checkout_output(self.command().args(["rm", &name])).map(drop));
        if self.started {
            checkout_output(self.command().arg("stop"))?;
            self.started = false;
        }
        if let Some(scratch) = self.scratch.take() { scratch.close()?; }
        removed
    }
}

#[cfg(all(feature = "ovnfs", unix))]
impl Drop for Ovnfs {
    fn drop(&mut self) {
        if self.close().is_err() && self.started {
            // Never walk or remove an active mount after a failed daemon stop.
            if let Some(scratch) = self.scratch.take() { let _ = scratch.keep(); }
        }
    }
}

fn ovnfs_binary() -> Option<PathBuf> {
    #[cfg(all(feature = "ovnfs", unix))]
    { omgui_util::exec::which("ovnfs").and_then(|path| omgui_util::fs::canonicalize(path).ok()) }
    #[cfg(not(all(feature = "ovnfs", unix)))]
    { None }
}

enum Cleanup {
    Git(&'static Backend),
    #[cfg(all(feature = "ovnfs", unix))]
    Ovnfs(Ovnfs),
}

pub fn backend_name() -> &'static str {
    if ovnfs_binary().is_some() { "ovnfs" } else { WORKTREE.name }
}

#[cfg(windows)]
type NativeId = (u32, u64);
#[cfg(unix)]
type NativeId = (u64, u64);
#[cfg(not(any(windows, unix)))]
type NativeId = ();

#[cfg(windows)]
fn native_id(path: &Path) -> Result<NativeId> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, GetFileInformationByHandle};
    let file = fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle belongs to `file`, and `info` is a valid output buffer.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    // Zero only means the filesystem doesn't report one; refuse rather than fall back to a path.
    if index == 0 { return Err(error(format!("{} has no stable filesystem identity", path.display()))); }
    Ok((info.dwVolumeSerialNumber, index))
}

#[cfg(unix)]
fn native_id(path: &Path) -> Result<NativeId> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::metadata(path)?;
    Ok((meta.dev(), meta.ino()))
}

#[cfg(not(any(windows, unix)))]
fn native_id(_: &Path) -> Result<NativeId> { Ok(()) }

/// The original checkout a patch was produced against, retained so an apply can refuse a
/// different checkout that now occupies the same path.
///
/// The canonical workspace and Git root name the checkout, and their concrete filesystem
/// identities tell a replacement at the same paths from the original.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckoutIdentity {
    workspace: PathBuf,
    root: PathBuf,
    workspace_id: NativeId,
    root_id: NativeId,
}

impl CheckoutIdentity {
    pub fn capture(workspace: &Path) -> Result<Self> {
        let workspace = omgui_util::fs::canonicalize(workspace)?;
        let root = toplevel(&workspace)?;
        Ok(Self { workspace_id: native_id(&workspace)?, root_id: native_id(&root)?, workspace, root })
    }

    pub fn workspace(&self) -> &Path { &self.workspace }

    pub fn root(&self) -> &Path { &self.root }

    /// Refuse when the recorded path now names a different checkout.
    pub fn recheck(&self) -> Result<()> {
        if Self::capture(&self.workspace)? != *self {
            return fail(Errc::Conflict, "the sandbox workspace was replaced since the run, so its patch was not applied");
        }
        Ok(())
    }
}

pub(crate) struct IsolatedCheckout {
    repo: PathBuf,
    name: String,
    root: PathBuf,
    path: PathBuf,
    baseline: String,
    cleanup: Option<Cleanup>,
}

impl IsolatedCheckout {
    pub(crate) fn create(workspace: &Path) -> Result<Self> {
        let source = omgui_util::fs::canonicalize(workspace)?;
        let repo = toplevel(&source)?;
        let relative = source.strip_prefix(&repo).map_err(|e| error(e.to_string()))?.to_path_buf();
        let name = omgui_util::text::unique("omgui-sandbox");
        #[cfg(all(feature = "ovnfs", unix))]
        if let Some(binary) = ovnfs_binary() {
            let (daemon, root) = Ovnfs::open(binary, &repo, &name)?;
            return Self::prepare(repo, name, root, &relative, Cleanup::Ovnfs(daemon));
        }
        let (root, backend) = match (WORKTREE.create)(&repo, &name) {
            Ok(root) => (root, &WORKTREE),
            Err(_) => ((CLONE.create)(&repo, &name)?, &CLONE),
        };
        Self::prepare(repo, name, root, &relative, Cleanup::Git(backend))
    }

    fn prepare(repo: PathBuf, name: String, root: PathBuf, relative: &Path, cleanup: Cleanup) -> Result<Self> {
        let needs_overlay = matches!(cleanup, Cleanup::Git(_));
        let mut checkout = Self { path: root.join(relative), root, repo, name, baseline: String::new(), cleanup: Some(cleanup) };
        if needs_overlay { overlay(&checkout.repo, &checkout.root)?; }
        checkout.baseline = String::from_utf8_lossy(&checkout.stage(&["write-tree"])?).trim().to_owned();
        Ok(checkout)
    }

    pub(crate) fn path(&self) -> &Path { &self.path }

    fn stage(&self, args: &[&str]) -> Result<Vec<u8>> {
        output(git(&self.root).args(["add", "-A", "--", "."]))?;
        output(git(&self.root).args(args))
    }

    pub(crate) fn patch(&self) -> Result<Vec<u8>> {
        self.stage(&["diff", "--cached", "--binary", "--no-ext-diff", &self.baseline, "--"])
    }

    fn remove(&mut self) -> Result<()> {
        let Some(cleanup) = &mut self.cleanup else { return Ok(()) };
        match cleanup {
            Cleanup::Git(backend) => (backend.remove)(&self.repo, &self.name, &self.root)?,
            #[cfg(all(feature = "ovnfs", unix))]
            Cleanup::Ovnfs(daemon) => daemon.close()?,
        }
        self.cleanup = None;
        Ok(())
    }

    pub(crate) fn close(mut self) -> Result<()> { self.remove() }
}

impl Drop for IsolatedCheckout {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

fn copy_entry(src: &Path, dst: &Path, boundary: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(src)?;
    remove_entry(dst)?;
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    if is_link(&meta) {
        #[cfg(unix)]
        {
            let _ = boundary;
            std::os::unix::fs::symlink(fs::read_link(src)?, dst)?;
        }
        #[cfg(not(unix))]
        {
            let resolved = omgui_util::fs::canonicalize(src).map_err(|e| error(format!("link {} can't be resolved: {e}", src.display())))?;
            if !resolved.starts_with(boundary) {
                return Err(error(format!("link {} points outside the workspace; refusing to copy it", src.display())));
            }
            if !fs::metadata(&resolved)?.is_file() {
                return Err(error(format!("link {} points to a directory or special file; only links to files are copied on Windows", src.display())));
            }
            fs::copy(&resolved, dst)?;
        }
    } else if meta.is_dir() {
        fs::create_dir(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            copy_entry(&entry.path(), &dst.join(entry.file_name()), boundary)?;
        }
    } else if meta.is_file() {
        fs::copy(src, dst)?;
        fs::set_permissions(dst, meta.permissions())?;
    } else {
        return Err(error(format!("unsupported workspace entry: {}", src.display())));
    }
    Ok(())
}

pub(crate) fn remove_entry(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(_) => Ok(()),
    }
}

fn overlay(source: &Path, checkout: &Path) -> Result<()> {
    let boundary = omgui_util::fs::canonicalize(source)?;
    let files = output(git(source).args(["ls-files", "--cached", "--others", "--exclude-standard", "-z"]))?;
    for path in files.split(|b| *b == 0).filter(|path| !path.is_empty()) {
        #[cfg(unix)]
        let path = Path::new(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(path));
        #[cfg(not(unix))]
        let path = Path::new(std::str::from_utf8(path).map_err(|e| error(e.to_string()))?);
        let (from, to) = (source.join(path), checkout.join(path));
        if fs::symlink_metadata(&from).is_ok() { copy_entry(&from, &to, &boundary)? } else { remove_entry(&to)? }
    }
    Ok(())
}

fn apply_pass(root: &Path, patch: &[u8], check: bool) -> Result<()> {
    let mut command = git(root);
    command.arg("apply").args(check.then_some("--check")).args(["--binary", "-"]);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = track(&mut command, Owner::Job("Sandbox patch".into()))?.spawn()?;
    std::io::Write::write_all(&mut child.stdin.take().expect("piped stdin"), patch)?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return fail(Errc::Conflict, format!("git apply: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(())
}

fn apply_to(root: &Path, patch: &[u8], before_write: impl FnOnce() -> Result<()>) -> Result<()> {
    apply_pass(root, patch, true)?;
    before_write()?;
    apply_pass(root, patch, false)
}

pub fn apply_patch(workspace: &Path, patch: &[u8]) -> Result<()> {
    let root = toplevel(workspace)?;
    apply_to(&root, patch, || Ok(()))
}

/// Apply a patch only to the exact checkout it was recorded against.
///
/// The identity is rechecked before `git apply --check` and again immediately before the write,
/// so a checkout that replaced the original at the same path is refused before anything changes.
pub fn apply_patch_verified(identity: &CheckoutIdentity, patch: &[u8]) -> Result<()> {
    identity.recheck()?;
    apply_to(identity.root(), patch, || identity.recheck())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchFile {
    pub path: String,
    pub added: usize,
    pub removed: usize,
    pub binary: bool,
}

pub fn patch_files(patch: &str) -> Vec<PatchFile> {
    let mut files: Vec<PatchFile> = Vec::new();
    let mut in_hunk = false;
    for line in patch.lines() {
        if let Some(header) = line.strip_prefix("diff --git ") {
            let path = header.rsplit_once(" b/").map_or(header, |(_, new)| new);
            files.push(PatchFile { path: path.to_owned(), added: 0, removed: 0, binary: false });
            in_hunk = false;
            continue;
        }
        let Some(file) = files.last_mut() else { continue };
        match line.as_bytes().first() {
            _ if line.starts_with("@@") => in_hunk = true,
            _ if line == "GIT binary patch" || (line.starts_with("Binary files ") && line.ends_with(" differ")) => file.binary = true,
            Some(b'+') if in_hunk => file.added += 1,
            Some(b'-') if in_hunk => file.removed += 1,
            _ => {}
        }
    }
    files
}

#[cfg(all(test, feature = "ovnfs", unix))]
mod ovnfs_tests {
    use super::*;

    fn git_output(dir: &Path, args: &[&str]) -> Vec<u8> {
        checkout_output(git(dir).args(args)).unwrap()
    }

    #[test]
    #[ignore = "requires real ovnfs and an unprivileged user able to mount its filesystem"]
    fn real_ovnfs_checkout_isolated_patch_and_unmount() {
        assert_eq!(backend_name(), "ovnfs", "ovnfs must be installed on PATH");
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        git_output(root, &["init", "-q"]);
        let source = root.join("src");
        fs::create_dir(&source).unwrap();
        let original = source.join("main.txt");
        fs::write(&original, "original\n").unwrap();
        fs::write(root.join(".gitignore"), ".env\n").unwrap();
        git_output(root, &["add", "."]);
        git_output(root, &["-c", "user.name=Test", "-c", "user.email=test@example.org", "commit", "-qm", "baseline"]);
        fs::write(&original, "staged\n").unwrap();
        git_output(root, &["add", "src/main.txt"]);
        fs::write(&original, "dirty\n").unwrap();
        fs::write(source.join(".env"), "host-only secret\n").unwrap();
        fs::write(source.join("draft.txt"), "untracked baseline\n").unwrap();
        let source_config = fs::read(root.join(".git/config")).unwrap();
        let source_index = fs::read(root.join(".git/index")).unwrap();

        let checkout = IsolatedCheckout::create(&source).expect("real ovnfs must mount the checkout");
        let Some(Cleanup::Ovnfs(daemon)) = &checkout.cleanup else { panic!("Git fallback is not ovnfs"); };
        let mounted = daemon.mount.clone();
        let state = daemon.state.clone();
        assert_ne!(native_id(&mounted).unwrap().0, native_id(mounted.parent().unwrap()).unwrap().0, "not a separately mounted filesystem");
        assert_eq!(fs::read_to_string(checkout.path().join("main.txt")).unwrap(), "dirty\n");
        assert_eq!(fs::read_to_string(checkout.path().join("draft.txt")).unwrap(), "untracked baseline\n");
        assert!(!checkout.path().join(".env").exists(), "ignored files must not be exposed to a worker");
        fs::write(checkout.path().join("main.txt"), "worker\n").unwrap();
        fs::write(checkout.path().join("new.txt"), "worker file\n").unwrap();
        let patch = String::from_utf8(checkout.patch().unwrap()).unwrap();
        assert!(patch.contains("-dirty\n") && patch.contains("+worker\n") && patch.contains("+worker file\n"), "{patch}");
        assert!(!patch.contains("draft.txt") && !patch.contains("staged") && !patch.contains(".env"), "{patch}");
        assert_eq!(fs::read_to_string(&original).unwrap(), "dirty\n");
        assert_eq!(fs::read(root.join(".git/config")).unwrap(), source_config);
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), source_index);
        checkout.close().expect("remove checkout and stop its daemon");
        assert!(!mounted.exists() && !state.exists(), "the mount and its private state survived teardown");
        assert!(!source.join("new.txt").exists(), "isolated changes reached the original");

        // Dropping an aborted checkout must also leave no mount or guest edits.
        let cancelled = IsolatedCheckout::create(&source).unwrap();
        let Some(Cleanup::Ovnfs(daemon)) = &cancelled.cleanup else { panic!("Git fallback is not ovnfs"); };
        let mounted = daemon.mount.clone();
        fs::write(cancelled.path().join("main.txt"), "aborted\n").unwrap();
        drop(cancelled);
        assert!(!mounted.exists());
        assert_eq!(fs::read_to_string(original).unwrap(), "dirty\n");
    }
}
