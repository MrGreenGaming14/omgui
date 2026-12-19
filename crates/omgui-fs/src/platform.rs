use std::{fs, io, path::Path};

pub fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        if meta.file_attributes() & 0x400 != 0 { return true; }
    }
    meta.is_symlink()
}

pub(crate) fn validate_component(name: &std::ffi::OsStr) -> io::Result<()> {
    if cfg!(windows) && name.as_encoded_bytes().contains(&b':') {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "drive or alternate stream in path"));
    }
    Ok(())
}

#[test]
fn confined_rejects_traversal_absolute_paths_and_links() {
    use super::confined;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    assert!(confined(root, Path::new("a/../secret")).is_err());
    assert!(confined(root, root).is_err());
    assert_eq!(confined(root, Path::new("a/b")).unwrap(), root.join("a/b"));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.parent().unwrap(), root.join("escape")).unwrap();
        assert!(confined(root, Path::new("escape/secret")).is_err());
        assert!(confined(root, Path::new("escape")).is_err());
        assert!(confined(&root.join("escape"), Path::new("secret")).is_err());
    }
}

#[cfg(unix)]
pub(crate) fn permissions(mode: Option<u32>) -> Option<fs::Permissions> {
    mode.map(<fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode)
}

#[cfg(not(unix))]
pub(crate) fn permissions(_: Option<u32>) -> Option<fs::Permissions> { None }

pub fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}
