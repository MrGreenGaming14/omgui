use std::path::Path;
#[cfg(windows)]
use std::path::Component;

pub(crate) fn program_name(token: &str) -> String {
    if cfg!(windows) { token.to_ascii_lowercase() } else { token.to_owned() }
}

#[cfg(windows)]
pub(crate) fn aliased(path: &Path) -> bool {
    use std::path::Prefix;
    path.components().any(|component| match component {
        Component::Prefix(prefix) => !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_) | Prefix::UNC(_, _)),
        Component::Normal(name) => {
            let text = name.to_string_lossy();
            text.contains(':') || text.ends_with('.') || text.ends_with(' ') || reserved_device(&text)
        }
        _ => false,
    })
}

#[cfg(not(windows))]
pub(crate) fn aliased(_: &Path) -> bool {
    false
}

#[cfg(windows)]
pub(crate) fn short_names(path: &Path) -> bool {
    path.components().any(|component| match component {
        Component::Normal(name) => {
            let text = name.to_string_lossy();
            text.as_bytes().windows(2).any(|pair| pair[0] == b'~' && pair[1].is_ascii_digit())
        }
        _ => false,
    })
}

#[cfg(not(windows))]
pub(crate) fn short_names(_: &Path) -> bool {
    false
}

#[cfg(windows)]
fn reserved_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    let mut chars = stem.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    let (fourth, fifth) = (chars.next(), chars.next());
    let device = fourth.is_none()
        && (prefix.eq_ignore_ascii_case("CON") || prefix.eq_ignore_ascii_case("NUL") || prefix.eq_ignore_ascii_case("AUX") || prefix.eq_ignore_ascii_case("PRN"));
    let port = fifth.is_none()
        && (prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT"))
        && fourth.is_some_and(|digit| matches!(digit, '1'..='9' | '\u{00B9}' | '\u{00B2}' | '\u{00B3}'));
    device || port
}

#[cfg(unix)]
pub(crate) fn links(_: &Path, meta: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.nlink()
}

#[cfg(windows)]
pub(crate) fn links(path: &Path, _: &std::fs::Metadata) -> u64 {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    let Ok(file) = std::fs::File::open(path) else { return u64::MAX };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) } == 0 {
        return u64::MAX;
    }
    u64::from(info.nNumberOfLinks)
}

#[cfg(unix)]
pub(crate) fn identity(meta: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

#[cfg(not(unix))]
pub(crate) fn identity(meta: &std::fs::Metadata) -> (u64, u64) {
    let modified = meta.modified().ok().and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |elapsed| elapsed.as_nanos() as u64);
    (meta.len(), modified)
}
