use crate::wire::WireEntry;
#[cfg(any(target_os = "linux", windows))]
use std::collections::hash_map::RandomState;
#[cfg(any(target_os = "linux", windows))]
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::path::{Component, Path};
#[cfg(any(target_os = "linux", windows))]
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(target_os = "linux")]
#[path = "fs/linux.rs"]
mod platform;
#[cfg(windows)]
#[path = "fs/windows.rs"]
mod platform;
#[cfg(not(any(target_os = "linux", windows)))]
#[path = "fs/other.rs"]
mod platform;

#[derive(Debug)]
pub(super) enum FsError {
    Outside,
    Link,
    IsDir,
    NotFile,
    NameRequired,
    Io(io::Error),
}

impl From<io::Error> for FsError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl FsError {
    pub(super) fn format_resolve(&self, path: &str) -> String {
        match self {
            Self::Outside => format!("{path} is outside the shared folder"),
            Self::Link => format!("{path} is a symlink"),
            Self::IsDir => format!("{path} is a folder"),
            Self::NotFile => "not a file".to_owned(),
            Self::NameRequired => "name a file to write".to_owned(),
            Self::Io(err) => format!("{path}: {err}"),
        }
    }

    pub(super) fn format_op(&self, path: &str) -> String {
        match self {
            Self::Outside => format!("{path} is outside the shared folder"),
            Self::Link => format!("{path} is a symlink"),
            Self::IsDir => format!("{path} is a folder"),
            Self::NotFile => "not a file".to_owned(),
            Self::NameRequired => "name a file to write".to_owned(),
            Self::Io(err) => err.to_string(),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct RelativePath {
    segments: Vec<String>,
}

impl RelativePath {
    pub(super) fn parse(path: &str, file_target: bool) -> Result<Self, FsError> {
        if path.contains('\0') {
            return Err(FsError::Outside);
        }
        if file_target && (path.ends_with('/') || (cfg!(windows) && path.ends_with('\\'))) {
            return Err(FsError::IsDir);
        }
        let mut segments = Vec::new();
        for part in Path::new(path).components() {
            match part {
                Component::CurDir => {}
                Component::Normal(seg) => {
                    let seg = seg.to_str().ok_or(FsError::Outside)?;
                    if !valid_segment(seg) {
                        return Err(FsError::Outside);
                    }
                    segments.push(seg.to_owned());
                }
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(FsError::Outside);
                }
            }
        }
        Ok(Self { segments })
    }

    pub(super) fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    pub(super) fn join(mut self, tail: Self) -> Self {
        self.segments.extend(tail.segments);
        self
    }

    pub(super) fn segments(&self) -> &[String] {
        &self.segments
    }
}

pub(super) fn valid_segment(name: &str) -> bool {
    if name.get(..11).is_some_and(|prefix| prefix.eq_ignore_ascii_case(".omgui-tmp-")) {
        return false;
    }
    if name.is_empty() || name == "." || name == ".." || name.contains('\0') {
        return false;
    }
    #[cfg(windows)]
    if name.chars().any(|ch| matches!(ch, '/' | '\\' | ':') || ch.is_control()) || name.ends_with([' ', '.']) {
        return false;
    }
    #[cfg(not(windows))]
    if name.contains('/') {
        return false;
    }
    true
}

pub(super) fn sort_entries(entries: &mut [WireEntry]) {
    entries.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
}

#[cfg(any(target_os = "linux", windows))]
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[cfg(any(target_os = "linux", windows))]
pub(super) fn next_temp_name() -> String {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(seq);
    hasher.write_u32(std::process::id());
    format!(".omgui-tmp-{}-{seq:x}-{:x}", std::process::id(), hasher.finish())
}

pub(super) struct Root {
    inner: platform::Root,
    canonical: String,
}

impl Root {
    pub(super) fn open(folder: &Path) -> Result<Self, FsError> {
        let (inner, canonical) = platform::Root::open(folder)?;
        Ok(Self { inner, canonical })
    }

    pub(super) fn canonical(&self) -> &str {
        &self.canonical
    }

    pub(super) fn check_list(&self, rel: &RelativePath) -> Result<(), FsError> {
        self.inner.check_list(rel.segments())
    }

    pub(super) fn check_read(&self, rel: &RelativePath) -> Result<(), FsError> {
        if rel.is_empty() {
            return Err(FsError::NotFile);
        }
        self.inner.check_read(rel.segments())
    }

    pub(super) fn check_write(&self, rel: &RelativePath) -> Result<(), FsError> {
        if rel.is_empty() {
            return Err(FsError::NameRequired);
        }
        self.inner.check_write(rel.segments())
    }

    pub(super) fn visit(&self, rel: &RelativePath, visit: impl FnMut(Option<WireEntry>) -> Result<(), FsError>) -> Result<(), FsError> {
        self.inner.visit(rel.segments(), visit)
    }

    pub(super) fn open_read(&self, rel: &RelativePath) -> Result<std::fs::File, FsError> {
        if rel.is_empty() {
            return Err(FsError::NotFile);
        }
        self.inner.open_read(rel.segments())
    }

    #[cfg(all(test, any(target_os = "linux", windows)))]
    fn list(&self, rel: &RelativePath) -> Result<Vec<WireEntry>, FsError> {
        let mut entries = Vec::new();
        self.visit(rel, |entry| {
            entries.extend(entry);
            Ok(())
        })?;
        sort_entries(&mut entries);
        Ok(entries)
    }

    #[cfg(all(test, any(target_os = "linux", windows)))]
    fn read(&self, rel: &RelativePath, max_bytes: u64) -> Result<Vec<u8>, FsError> {
        use std::io::Read;
        let mut bytes = Vec::new();
        self.open_read(rel)?.take(max_bytes + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > max_bytes {
            return Err(io::Error::other(super::too_big("opened")).into());
        }
        Ok(bytes)
    }

    pub(super) fn write_atomic_checked(
        &self,
        rel: &RelativePath,
        bytes: &[u8],
        before_commit: impl Fn() -> io::Result<()>,
    ) -> Result<(), FsError> {
        if rel.is_empty() {
            return Err(FsError::NameRequired);
        }
        self.inner.write_atomic_checked(rel.segments(), bytes, before_commit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_path_rejects_escapes_and_accepts_normal_paths() {
        assert!(RelativePath::parse("", false).unwrap().is_empty());
        assert!(RelativePath::parse(".", false).unwrap().is_empty());
        assert_eq!(RelativePath::parse("./docs/notes.txt", true).unwrap().segments(), ["docs", "notes.txt"]);

        for escape in ["../secret.txt", "docs/../../secret.txt", "/etc/passwd", "a\0b"] {
            assert!(matches!(RelativePath::parse(escape, false), Err(FsError::Outside)), "{escape}");
        }
        assert!(matches!(RelativePath::parse("notes.txt/", true), Err(FsError::IsDir)));
        #[cfg(windows)]
        for win_bad in ["C:\\Windows", "notes.txt:ads", "notes.txt ", "notes.txt."] {
            assert!(matches!(RelativePath::parse(win_bad, true), Err(FsError::Outside)), "{win_bad}");
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn ordinary_operations_and_commit_rollback_work_within_anchored_root() {
        let temp = tempfile::tempdir().unwrap();
        let base = omgui_util::fs::canonicalize(temp.path()).unwrap();
        let share = base.join("share");
        std::fs::create_dir_all(share.join("docs")).unwrap();
        std::fs::write(share.join("notes.txt"), b"original").unwrap();
        std::fs::write(share.join("docs/guide.md"), b"hello").unwrap();

        let root = Root::open(&share).unwrap();
        assert_eq!(root.canonical(), share.to_str().unwrap());

        let entries = root.list(&RelativePath::parse("", false).unwrap()).unwrap();
        assert_eq!(
            entries.iter().map(|e| (e.name.as_str(), e.dir, e.size)).collect::<Vec<_>>(),
            [("docs", true, 0), ("notes.txt", false, 8)]
        );

        let data = root.read(&RelativePath::parse("docs/guide.md", true).unwrap(), 1024).unwrap();
        assert_eq!(data, b"hello");

        let rel_existing = RelativePath::parse("notes.txt", true).unwrap();
        let err = root
            .write_atomic_checked(&rel_existing, b"denied", || Err(io::Error::new(io::ErrorKind::PermissionDenied, "revoked")))
            .unwrap_err();
        assert!(err.format_op("notes.txt").contains("revoked"));
        assert_eq!(std::fs::read(share.join("notes.txt")).unwrap(), b"original");
        assert_eq!(std::fs::read_dir(&share).unwrap().count(), 2);

        let rel_nested = RelativePath::parse("new_sub/nested/out.txt", true).unwrap();
        let err = root
            .write_atomic_checked(&rel_nested, b"denied", || Err(io::Error::new(io::ErrorKind::PermissionDenied, "revoked")))
            .unwrap_err();
        assert!(err.format_op("new_sub/nested/out.txt").contains("revoked"));
        assert!(!share.join("new_sub").exists());
        assert_eq!(std::fs::read_dir(&share).unwrap().count(), 2);

        root.write_atomic_checked(&rel_nested, b"committed", || Ok(())).unwrap();
        assert_eq!(std::fs::read(share.join("new_sub/nested/out.txt")).unwrap(), b"committed");

        root.write_atomic_checked(&rel_existing, b"updated", || Ok(())).unwrap();
        assert_eq!(std::fs::read(share.join("notes.txt")).unwrap(), b"updated");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_retained_root_stays_anchored_across_rename_and_rejects_links() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let base = omgui_util::fs::canonicalize(temp.path()).unwrap();
        let share = base.join("share");
        let outside = base.join("outside");
        std::fs::create_dir_all(&share).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(share.join("inside.txt"), b"inside").unwrap();
        std::fs::write(outside.join("secret.txt"), b"outside").unwrap();
        symlink(outside.join("secret.txt"), share.join("link.txt")).unwrap();
        symlink(&outside, share.join("link_dir")).unwrap();

        let root = Root::open(&share).unwrap();
        assert!(matches!(root.read(&RelativePath::parse("link.txt", true).unwrap(), 1024), Err(FsError::Link)));
        assert!(matches!(root.list(&RelativePath::parse("link_dir", false).unwrap()), Err(FsError::Link)));
        assert!(matches!(root.check_write(&RelativePath::parse("link.txt", true).unwrap()), Err(FsError::Link)));
        assert!(matches!(root.check_write(&RelativePath::parse("link_dir/x.txt", true).unwrap()), Err(FsError::Link)));

        let listed = root.list(&RelativePath::parse("", false).unwrap()).unwrap();
        assert_eq!(listed.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["inside.txt"]);

        let renamed = base.join("share_renamed");
        std::fs::rename(&share, &renamed).unwrap();
        symlink(&outside, &share).unwrap();

        assert_eq!(root.read(&RelativePath::parse("inside.txt", true).unwrap(), 1024).unwrap(), b"inside");
        root.write_atomic_checked(&RelativePath::parse("new.txt", true).unwrap(), b"safe", || Ok(())).unwrap();
        assert_eq!(std::fs::read(renamed.join("new.txt")).unwrap(), b"safe");
        assert!(!outside.join("new.txt").exists());
        assert!(matches!(Root::open(&share), Err(FsError::Link)));
    }

    #[cfg(windows)]
    #[test]
    fn windows_retained_root_stays_anchored_across_rename_and_replacement() {
        let temp = tempfile::tempdir().unwrap();
        let base = omgui_util::fs::canonicalize(temp.path()).unwrap();
        let share = base.join("share");
        let replacement = base.join("share_renamed");
        std::fs::create_dir_all(&share).unwrap();
        std::fs::write(share.join("inside.txt"), b"inside").unwrap();

        let root = Root::open(&share).unwrap();
        std::fs::rename(&share, &replacement).unwrap();
        std::fs::create_dir_all(&share).unwrap();
        std::fs::write(share.join("inside.txt"), b"replaced").unwrap();

        assert_eq!(root.read(&RelativePath::parse("inside.txt", true).unwrap(), 1024).unwrap(), b"inside");
        root.write_atomic_checked(&RelativePath::parse("sub/new.txt", true).unwrap(), b"safe", || Ok(())).unwrap();
        assert_eq!(std::fs::read(replacement.join("sub/new.txt")).unwrap(), b"safe");
        assert!(!share.join("sub").exists());
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    #[test]
    fn unsupported_platform_root_open_fails_closed() {
        let temp = tempfile::tempdir().unwrap();
        let share = temp.path().join("share");
        std::fs::create_dir_all(&share).unwrap();
        let err = Root::open(&share).err().unwrap();
        assert!(matches!(err, FsError::Io(ref io_err) if io_err.kind() == io::ErrorKind::Unsupported));
    }
}
