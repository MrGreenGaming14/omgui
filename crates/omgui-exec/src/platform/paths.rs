use std::{io, path::{Path, PathBuf}};

pub fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    #[cfg(windows)]
    return dunce::canonicalize(path);
    #[cfg(not(windows))]
    path.as_ref().canonicalize()
}

#[cfg(windows)]
pub use dunce::simplified as simplify;
