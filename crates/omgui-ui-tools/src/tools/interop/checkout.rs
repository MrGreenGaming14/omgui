use std::path::{Path, PathBuf};

use super::git;

const OUTSIDE: &str = "cwd_outside_repository";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Checkout {
    pub(super) cwd: PathBuf,
    source: PathBuf,
    root: PathBuf,
    common: PathBuf,
}

impl Checkout {
    pub(super) fn resolve(source: &Path, path: &Path, root_only: bool) -> Result<Self, &'static str> {
        let source = directory(source).ok_or("parent_cwd_unavailable")?;
        let cwd = directory(path).ok_or(OUTSIDE)?;
        let registered = git(&source, &["worktree", "list", "--porcelain", "-z"], None).map_err(|_| "cwd_repository_unavailable")?;
        let root = registered.split("\0\0").filter_map(|record| {
            let mut fields = record.split('\0');
            let path = fields.next()?.strip_prefix("worktree ")?;
            if fields.any(|field| field == "bare" || field == "prunable" || field.starts_with("prunable ")) { return None; }
            directory(Path::new(path)).filter(|root| cwd.starts_with(root))
        }).max_by_key(|root| root.as_os_str().len()).ok_or(OUTSIDE)?;
        let relative = cwd.strip_prefix(&root).map_err(|_| OUTSIDE)?;
        if (root_only && cwd != root) || relative.components().any(|part| {
            let name = part.as_os_str();
            name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case(".agents")
        }) { return Err(OUTSIDE); }

        // Registration alone isn't enough: a nested or replaced checkout may belong to a different repo.
        let info = git(&cwd, &["rev-parse", "--path-format=absolute", "--show-toplevel", "--git-common-dir"], None).map_err(|_| OUTSIDE)?;
        let mut paths = info.lines().map(|path| directory(Path::new(path)));
        let common = common_dir(&source).ok_or(OUTSIDE)?;
        if paths.next().flatten().as_ref() != Some(&root) || paths.next().flatten().as_ref() != Some(&common) || paths.next().is_some() {
            return Err(OUTSIDE);
        }
        Ok(Self { cwd, source, root, common })
    }

    pub(super) fn verify(&self) -> Result<(), &'static str> {
        if Self::resolve(&self.source, &self.cwd, false).as_ref() != Ok(self) { return Err("cwd_changed"); }
        Ok(())
    }
}

fn common_dir(cwd: &Path) -> Option<PathBuf> {
    let path = git(cwd, &["rev-parse", "--path-format=absolute", "--git-common-dir"], None).ok()?;
    directory(Path::new(path.trim_end_matches(['\r', '\n'])))
}

fn directory(path: &Path) -> Option<PathBuf> {
    if !local_absolute(path) { return None; }
    let path = omgui_util::fs::canonicalize(path).ok()?;
    (local_absolute(&path) && path.is_dir()).then_some(path)
}

fn local_absolute(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if !matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))) {
            return false;
        }
    }
    path.is_absolute()
}
