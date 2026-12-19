use super::FsError;
#[cfg(any(target_os = "linux", windows))]
use super::valid_segment;
#[cfg(any(target_os = "linux", windows))]
use std::collections::hash_map::RandomState;
#[cfg(any(target_os = "linux", windows))]
use std::hash::{BuildHasher, Hasher};
#[cfg(any(target_os = "linux", windows))]
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod native;
#[cfg(windows)]
#[path = "windows.rs"]
mod native;
#[cfg(not(any(target_os = "linux", windows)))]
#[path = "other.rs"]
mod native;

pub(super) use native::Root;

#[cfg(windows)]
pub(super) fn valid_filename(name: &str) -> bool {
    !name.chars().any(|ch| matches!(ch, '/' | '\\' | ':') || ch.is_control()) && !name.ends_with([' ', '.'])
}

#[cfg(not(windows))]
pub(super) fn valid_filename(name: &str) -> bool {
    !name.contains('/')
}

#[cfg(any(target_os = "linux", windows))]
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[cfg(any(target_os = "linux", windows))]
fn next_temp_name() -> String {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(seq);
    hasher.write_u32(std::process::id());
    format!(".omgui-tmp-{}-{seq:x}-{:x}", std::process::id(), hasher.finish())
}
