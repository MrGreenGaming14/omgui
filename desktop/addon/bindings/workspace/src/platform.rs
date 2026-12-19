use sha2::{Digest, Sha256};
use std::fs::{self, Metadata};
use std::path::Path;

pub(crate) fn valid_session_suffix(id: &str) -> bool {
    !cfg!(windows) || !id.ends_with('.')
}

pub(crate) fn linked(meta: &Metadata) -> bool {
    let linked = meta.file_type().is_symlink();
    #[cfg(windows)]
    let linked = linked || {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    };
    linked
}

pub(crate) fn hash_grant_metadata(hash: &mut Sha256, meta: &Metadata) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        hash.update(meta.dev().to_le_bytes());
        hash.update(meta.ino().to_le_bytes());
        hash.update(meta.ctime().to_le_bytes());
        hash.update(meta.ctime_nsec().to_le_bytes());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        hash.update(meta.creation_time().to_le_bytes());
        hash.update(meta.last_write_time().to_le_bytes());
    }
}

#[derive(PartialEq, Eq)]
pub(crate) struct Stamp {
    kind: fs::FileType,
    len: u64,
    modified: Option<std::time::SystemTime>,
    created: Option<std::time::SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, u32, i64, i64),
}

impl Stamp {
    pub(crate) fn for_path(path: &Path) -> Option<Self> {
        fs::symlink_metadata(path).ok().as_ref().map(Self::of)
    }

    fn of(meta: &Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            kind: meta.file_type(),
            len: if meta.is_dir() { 0 } else { meta.len() },
            modified: if meta.is_dir() { None } else { meta.modified().ok() },
            created: meta.created().ok(),
            #[cfg(unix)]
            identity: {
                let (changed, changed_ns) = if meta.is_dir() { (0, 0) } else { (meta.ctime(), meta.ctime_nsec()) };
                (meta.dev(), meta.ino(), meta.mode(), changed, changed_ns)
            },
        }
    }
}
