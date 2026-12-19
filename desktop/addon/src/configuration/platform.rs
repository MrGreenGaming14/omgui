use std::fs::Metadata;
use std::path::Path;

pub fn is_local_absolute(folder: &Path) -> bool {
    #[cfg(windows)]
    if !matches!(folder.components().next(), Some(std::path::Component::Prefix(prefix))
        if matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
    {
        return false;
    }
    folder.is_absolute()
}

pub(crate) fn linked(metadata: &Metadata) -> bool {
    let linked = metadata.is_symlink();
    #[cfg(windows)]
    let linked = {
        use std::os::windows::fs::MetadataExt;
        linked || metadata.file_attributes() & 0x400 != 0
    };
    linked
}

#[cfg(not(test))]
pub(crate) fn hash_routing_metadata(hash: &mut sha2::Sha256, meta: &Metadata) -> Option<()> {
    use sha2::Digest;
    hash.update(meta.len().to_le_bytes());
    hash.update(meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos().to_le_bytes());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        hash.update(meta.ino().to_le_bytes());
        hash.update(meta.ctime().to_le_bytes());
        hash.update(meta.ctime_nsec().to_le_bytes());
    }
    Some(())
}
