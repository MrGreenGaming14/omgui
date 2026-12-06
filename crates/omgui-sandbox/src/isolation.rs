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
    track(cmd, Owner::Job("Sandbox checkout".into()))?;
    checkout_output(cmd)
}

// Cleanup must still be able to remove an abandoned checkout during shutdown.
fn checkout_output(cmd: &mut Command) -> Result<Vec<u8>> {
    let out = cmd.output()?;
    if !out.status.success() {
        let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy()).collect();
        return Err(error(format!("{} {}: {}", cmd.get_program().to_string_lossy(), args.join(" "), String::from_utf8_lossy(&out.stderr).trim())));
    }
    Ok(out.stdout)
}

fn git(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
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

#[cfg(feature = "ovnfs")]
const OVNFS: Backend = Backend {
    name: "ovnfs",
    create: |repo, name| {
        let root = PathBuf::from(String::from_utf8_lossy(&output(Command::new("ovnfs").args(["new", "--name", name]).current_dir(repo))?).trim());
        if !root.is_dir() {
            let _ = checkout_output(Command::new("ovnfs").args(["rm", name]).current_dir(repo));
            return Err(error("ovnfs returned no checkout directory"));
        }
        Ok(root)
    },
    remove: |repo, name, _| checkout_output(Command::new("ovnfs").args(["rm", name]).current_dir(repo)).map(drop),
};

fn backends() -> &'static [&'static Backend] {
    #[cfg(feature = "ovnfs")]
    if cfg!(unix) && omgui_util::exec::which("ovnfs").is_some() {
        return &[&OVNFS];
    }
    &[&WORKTREE, &CLONE]
}

pub fn backend_name() -> &'static str {
    backends()[0].name
}

pub(crate) struct IsolatedCheckout {
    repo: PathBuf,
    name: String,
    root: PathBuf,
    path: PathBuf,
    baseline: String,
    backend: &'static Backend,
}

impl IsolatedCheckout {
    pub(crate) fn create(workspace: &Path) -> Result<Self> {
        let source = omgui_util::fs::canonicalize(workspace)?;
        let repo = toplevel(&source)?;
        let relative = source.strip_prefix(&repo).map_err(|e| error(e.to_string()))?.to_path_buf();
        let name = omgui_util::text::unique("omgui-sandbox");
        let mut failure = error("no checkout backend");
        for &backend in backends() {
            match (backend.create)(&repo, &name) {
                Ok(root) => {
                    let mut checkout = Self { path: root.join(&relative), root, repo, name, baseline: String::new(), backend };
                    overlay(&checkout.repo, &checkout.root)?;
                    checkout.baseline = String::from_utf8_lossy(&checkout.stage(&["write-tree"])?).trim().to_owned();
                    return Ok(checkout);
                }
                Err(e) => failure = e,
            }
        }
        Err(failure)
    }

    pub(crate) fn path(&self) -> &Path { &self.path }

    fn stage(&self, args: &[&str]) -> Result<Vec<u8>> {
        output(git(&self.root).args(["add", "-A", "--", "."]))?;
        output(git(&self.root).args(args))
    }

    pub(crate) fn patch(&self) -> Result<Vec<u8>> {
        self.stage(&["diff", "--cached", "--binary", "--no-ext-diff", &self.baseline, "--"])
    }
}

impl Drop for IsolatedCheckout {
    fn drop(&mut self) {
        if self.root.exists() {
            let _ = (self.backend.remove)(&self.repo, &self.name, &self.root);
        }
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

pub fn apply_patch(workspace: &Path, patch: &[u8]) -> Result<()> {
    let root = toplevel(workspace)?;
    for check in [true, false] {
        let mut command = git(&root);
        command.arg("apply").args(check.then_some("--check")).args(["--binary", "-"]);
        track(&mut command, Owner::Job("Sandbox patch".into()))?;
        let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        std::io::Write::write_all(&mut child.stdin.take().expect("piped stdin"), patch)?;
        let out = child.wait_with_output()?;
        if !out.status.success() {
            return fail(Errc::Conflict, format!("git apply: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
    }
    Ok(())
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
