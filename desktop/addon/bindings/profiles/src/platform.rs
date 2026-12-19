use std::path::Path;

pub(crate) fn is_unc(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let text = path.as_os_str().to_string_lossy();
        if text.starts_with('/') || text.starts_with('\\') {
            return true;
        }
        path.components().any(|component| match component {
            Component::Prefix(prefix) => matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..)),
            _ => false,
        })
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}
