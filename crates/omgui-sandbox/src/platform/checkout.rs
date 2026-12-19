use super::*;

#[cfg(test)]
#[path = "../isolation/ovnfs_tests.rs"]
mod ovnfs_tests;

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

#[cfg(all(feature = "ovnfs", unix))]
pub(super) struct Ovnfs {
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
        let directory = omgui_exec::paths::canonicalize(scratch.path())?;
        let mount = directory.join("mount");
        let state = directory.join("state");
        fs::create_dir(&mount)?;
        let before = native_id(&mount)?;
        let mut daemon = Self { binary, scratch: Some(scratch), mount, state, repo: repo.into(), checkout: None, started: true };
        checkout_output(daemon.command().arg("start"))?;
        daemon.checkout = Some(name.to_owned());
        let stdout = checkout_output(daemon.command().args(["new", "--name", name, "--rule", "hidden ignored & !tracked"]))?;
        let path = Path::new(std::str::from_utf8(&stdout).map_err(|_| error("ovnfs returned a non-UTF-8 path"))?.trim());
        let root = omgui_exec::paths::canonicalize(path)?;
        let expected = omgui_exec::paths::canonicalize(&daemon.mount)?.join(name);
        if !path.is_absolute() || root != expected || root.starts_with(repo) || native_id(&daemon.mount)? == before || toplevel(&root)? != root {
            return Err(error("ovnfs did not return a private mounted Git checkout"));
        }
        let git_dir = output(git(&root).args(["rev-parse", "--absolute-git-dir"]))?;
        let git_dir = omgui_exec::paths::canonicalize(String::from_utf8_lossy(&git_dir).trim_end())?;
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
        if self.close().is_err() && self.started
            && let Some(scratch) = self.scratch.take() { let _ = scratch.keep(); }
    }
}

pub(super) fn ovnfs_binary() -> Option<PathBuf> {
    #[cfg(all(feature = "ovnfs", unix))]
    { omgui_exec::program::which("ovnfs").and_then(|path| omgui_exec::paths::canonicalize(path).ok()) }
    #[cfg(not(all(feature = "ovnfs", unix)))]
    { None }
}

pub(super) enum Cleanup {
    Git(&'static Backend),
    #[cfg(all(feature = "ovnfs", unix))]
    Ovnfs(Ovnfs),
}

impl Cleanup {
    pub(super) fn create(repo: &Path, name: &str) -> Result<(Self, PathBuf)> {
        #[cfg(all(feature = "ovnfs", unix))]
        if let Some(binary) = ovnfs_binary() {
            let (daemon, root) = Ovnfs::open(binary, repo, name)?;
            return Ok((Self::Ovnfs(daemon), root));
        }
        match (WORKTREE.create)(repo, name) {
            Ok(root) => Ok((Self::Git(&WORKTREE), root)),
            Err(_) => Ok((Self::Git(&CLONE), (CLONE.create)(repo, name)?)),
        }
    }

    pub(super) fn remove(&mut self, repo: &Path, name: &str, root: &Path) -> Result<()> {
        match self {
            Self::Git(backend) => (backend.remove)(repo, name, root),
            #[cfg(all(feature = "ovnfs", unix))]
            Self::Ovnfs(daemon) => daemon.close(),
        }
    }
}

#[cfg(windows)]
pub(super) type NativeId = (u32, u64);
#[cfg(unix)]
pub(super) type NativeId = (u64, u64);
#[cfg(not(any(windows, unix)))]
pub(super) type NativeId = ();

#[cfg(windows)]
pub(super) fn native_id(path: &Path) -> Result<NativeId> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, GetFileInformationByHandle};
    let file = fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    if index == 0 { return Err(error(format!("{} has no stable filesystem identity", path.display()))); }
    Ok((info.dwVolumeSerialNumber, index))
}

#[cfg(unix)]
pub(super) fn native_id(path: &Path) -> Result<NativeId> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::metadata(path)?;
    Ok((meta.dev(), meta.ino()))
}

#[cfg(not(any(windows, unix)))]
pub(super) fn native_id(_: &Path) -> Result<NativeId> { Ok(()) }

#[cfg(unix)]
pub(super) fn copy_link(src: &Path, dst: &Path, _: &Path) -> Result<()> {
    Ok(std::os::unix::fs::symlink(fs::read_link(src)?, dst)?)
}

#[cfg(not(unix))]
pub(super) fn copy_link(src: &Path, dst: &Path, boundary: &Path) -> Result<()> {
    let resolved = omgui_exec::paths::canonicalize(src).map_err(|e| error(format!("link {} can't be resolved: {e}", src.display())))?;
    if !resolved.starts_with(boundary) {
        return Err(error(format!("link {} points outside the workspace; refusing to copy it", src.display())));
    }
    if !fs::metadata(&resolved)?.is_file() {
        return Err(error(format!("link {} points to a directory or special file; only links to files are copied on Windows", src.display())));
    }
    fs::copy(&resolved, dst)?;
    Ok(())
}

pub(super) fn git_path(path: &[u8]) -> Result<&Path> {
    #[cfg(unix)]
    let path = Path::new(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(path));
    #[cfg(not(unix))]
    let path = Path::new(std::str::from_utf8(path).map_err(|e| error(e.to_string()))?);
    Ok(path)
}
