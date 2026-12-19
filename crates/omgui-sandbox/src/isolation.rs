#[path = "platform/checkout.rs"]
mod platform;

pub(crate) use platform::is_link;
use platform::{Cleanup, NativeId, native_id, ovnfs_binary};
use omgui_util::error::fail;
use omgui_util_api::error::{Errc, Error, Result};
use omgui_util::exec::NoWindow;
use omgui_util::workload::{Owner, track};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn error(message: impl Into<String>) -> Error {
    omgui_util::error::err(Errc::Io, format!("isolation: {}", message.into()))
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

pub fn backend_name() -> &'static str {
    if ovnfs_binary().is_some() { "ovnfs" } else { WORKTREE.name }
}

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
        let relative = source.strip_prefix(&repo).map_err(|e| error(e.to_string()))?;
        let name = omgui_util::text::unique("omgui-sandbox");
        let (cleanup, root) = Cleanup::create(&repo, &name)?;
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
        cleanup.remove(&self.repo, &self.name, &self.root)?;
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
        platform::copy_link(src, dst, boundary)?;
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
        let path = platform::git_path(path)?;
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
