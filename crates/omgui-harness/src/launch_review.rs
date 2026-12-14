//! Discover and display repository startup files before an independently launched child can run them.

use std::{fs, io::{self, Read}, path::{Path, PathBuf}};

use omgui_contracts_harness::LaunchReviewFile;
use omgui_util::error::{Errc, Error, Result};

pub(crate) fn review(cwd: &Path, project_files: &[&str]) -> Result<Vec<LaunchReviewFile>> {
    let mut files = Vec::new();
    visit(cwd, project_files, |level, path, meta| {
        files.push(LaunchReviewFile { level, content: content(&path, &meta)?, path });
        Ok(())
    })?;
    Ok(files)
}

/// Paths are adapter-owned, with at most one containing directory. Check that directory
/// as well as each file so review cannot traverse a linked settings folder.
pub(crate) fn visit(cwd: &Path, project_files: &[&str], mut found: impl FnMut(usize, PathBuf, fs::Metadata) -> Result<()>) -> Result<()> {
    let cwd = omgui_util::fs::canonicalize(cwd)?;
    for (level, ancestor) in cwd.ancestors().enumerate() {
        let mut checked_dir = None;
        let mut dir_exists = false;
        for relative in project_files.iter().copied().map(Path::new) {
            let dir = relative.parent().filter(|dir| !dir.as_os_str().is_empty());
            if dir != checked_dir {
                dir_exists = match dir {
                    Some(dir) => entry(&ancestor.join(dir), true)?.is_some(),
                    None => true,
                };
                checked_dir = dir;
            }
            if dir.is_some() && !dir_exists { continue; }
            let path = ancestor.join(relative);
            if let Some(meta) = entry(&path, false)? { found(level, path, meta)?; }
        }
    }
    Ok(())
}

fn entry(path: &Path, directory: bool) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !linked(&meta) && (if directory { meta.is_dir() } else { meta.is_file() }) => Ok(Some(meta)),
        Ok(_) => Err(Error::new(Errc::InvalidArgument, format!("{} isn't a plain {}; a delegated launch won't run a linked or special startup file", path.display(), if directory { "folder" } else { "file" }))),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(Error::new(Errc::Io, format!("{}: {err}", path.display()))),
    }
}

fn linked(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() { return true; }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 { return true; }
    }
    false
}

const REVIEW_LIMIT: u64 = 64 * 1024;

fn content(path: &Path, meta: &fs::Metadata) -> Result<String> {
    let too_large = |size: u64| Error::new(Errc::InvalidArgument, format!("{} is {size} bytes; a startup file shown for approval must be at most 64 KiB", path.display()));
    if meta.len() > REVIEW_LIMIT { return Err(too_large(meta.len())); }
    let mut bytes = Vec::new();
    fs::File::open(path).and_then(|file| file.take(REVIEW_LIMIT + 1).read_to_end(&mut bytes))
        .map_err(|err| Error::new(Errc::Io, format!("{}: {err}", path.display())))?;
    if bytes.len() as u64 > REVIEW_LIMIT { return Err(too_large(bytes.len() as u64)); }
    String::from_utf8(bytes).map_err(|_| Error::new(Errc::Parse, format!("{} isn't valid UTF-8", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILES: &[&str] = &[".claude/settings.json", ".claude/settings.local.json", ".mcp.json", ".codex/config.toml", ".codex/hooks.json"];

    #[test]
    fn startup_files_include_ancestors_and_exclude_context_files() {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("project");
        fs::create_dir_all(cwd.join(".claude")).unwrap();
        fs::create_dir(root.path().join(".codex")).unwrap();
        for (base, path) in [
            (&cwd, ".claude/settings.json"), (&cwd, ".claude/settings.local.json"), (&cwd, "CLAUDE.md"),
            (&cwd, "AGENTS.md"), (&cwd, ".mcp.json"), (&root.path().to_path_buf(), ".codex/config.toml"),
            (&root.path().to_path_buf(), ".codex/hooks.json"),
        ] {
            fs::write(base.join(path), path).unwrap();
        }
        let found = review(&cwd, FILES).unwrap();
        assert_eq!(found.iter().map(|file| (file.level, file.content.as_str())).collect::<Vec<_>>(), [
            (0, ".claude/settings.json"), (0, ".claude/settings.local.json"), (0, ".mcp.json"),
            (1, ".codex/config.toml"), (1, ".codex/hooks.json"),
        ]);
    }

    #[test]
    fn refuses_special_and_oversized_files_without_truncating() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(".mcp.json");
        fs::create_dir(&path).unwrap();
        assert_eq!(review(root.path(), FILES).unwrap_err().code, Errc::InvalidArgument);
        fs::remove_dir(&path).unwrap();
        let bytes = vec![b' '; REVIEW_LIMIT as usize + 1];
        fs::write(&path, &bytes[..REVIEW_LIMIT as usize]).unwrap();
        assert_eq!(review(root.path(), FILES).unwrap()[0].content.len(), REVIEW_LIMIT as usize);
        fs::write(&path, bytes).unwrap();
        assert!(review(root.path(), FILES).unwrap_err().msg.contains("at most 64 KiB"));
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn refuses_linked_settings_files_and_directories() {
        #[cfg(unix)]
        use std::os::unix::fs::{symlink as link_dir, symlink as link_file};
        #[cfg(windows)]
        use std::os::windows::fs::{symlink_dir as link_dir, symlink_file as link_file};

        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("real");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("settings.json"), "{}").unwrap();
        let linked_dir = root.path().join(".claude");
        let linked = link_dir(&real, &linked_dir);
        #[cfg(windows)]
        if linked.as_ref().is_err_and(|error| error.raw_os_error() == Some(1314)) {
            return; // Symlinks require Developer Mode or a privilege on Windows.
        }
        linked.unwrap();
        assert!(review(root.path(), FILES).unwrap_err().msg.contains("isn't a plain folder"));
        #[cfg(unix)]
        fs::remove_file(linked_dir).unwrap();
        #[cfg(windows)]
        fs::remove_dir(linked_dir).unwrap();
        link_file(real.join("settings.json"), root.path().join(".mcp.json")).unwrap();
        assert!(review(root.path(), FILES).unwrap_err().msg.contains("isn't a plain file"));
    }
}
