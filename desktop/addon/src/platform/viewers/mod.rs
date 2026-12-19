use std::path::Path;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::open;
#[cfg(windows)]
pub(crate) use omgui_napi::platform::windows_image_file::{open, open_for_history as open_scoped_file};
#[cfg(not(windows))]
pub(crate) use open as open_scoped_file;

#[cfg(not(any(unix, windows)))]
pub(crate) fn open(_: &Path, _: &Path) -> std::io::Result<std::fs::File> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(windows)]
pub(crate) fn strip_root<'a>(target: &'a Path, root: &Path) -> Option<&'a Path> {
    use std::path::{Component, Prefix};
    let mut root = root.components();
    let mut target = target.components();
    let (Some(Component::Prefix(root_prefix)), Some(Component::Prefix(target_prefix))) =
        (root.next(), target.next()) else { return None };
    let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = root_prefix.kind() else { return None };
    if target_prefix.kind() != Prefix::Disk(drive) { return None; }
    for part in root {
        if target.next() != Some(part) { return None; }
    }
    Some(target.as_path())
}

#[cfg(not(windows))]
pub(crate) fn strip_root<'a>(target: &'a Path, root: &Path) -> Option<&'a Path> {
    target.strip_prefix(root).ok()
}

pub(crate) fn image_path_rules(name: &[u8]) -> (&[u8], &'static [u8]) {
    #[cfg(windows)]
    let drive_absolute = matches!(name, [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic());
    #[cfg(not(windows))]
    let drive_absolute = false;
    if drive_absolute { (&name[2..], b":?#") } else { (name, b"\\:?#") }
}
