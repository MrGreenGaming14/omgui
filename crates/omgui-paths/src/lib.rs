use std::{fs, io, path::{Component, Path, PathBuf}};

pub fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    #[cfg(windows)]
    return dunce::canonicalize(path);
    #[cfg(not(windows))]
    path.as_ref().canonicalize()
}

#[cfg(windows)]
pub use dunce::simplified as simplify;

pub fn confine(root: &Path, rel: &Path) -> io::Result<PathBuf> {
    let escape = || io::Error::new(io::ErrorKind::PermissionDenied, format!("{} is outside {}", rel.display(), root.display()));
    let root = canonicalize(root)?;
    if rel.components().any(|part| !matches!(part, Component::Normal(_) | Component::CurDir)) {
        return Err(escape());
    }
    let joined = root.join(rel.components().filter(|part| *part != Component::CurDir).collect::<PathBuf>());
    let (mut existing, mut missing) = (joined.as_path(), Vec::new());
    let real = loop {
        match canonicalize(existing) {
            Ok(real) => break real,
            Err(err) if err.kind() == io::ErrorKind::NotFound && fs::symlink_metadata(existing).is_err() => {
                missing.extend(existing.file_name());
                existing = existing.parent().ok_or_else(escape)?;
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Err(escape()),
            Err(err) => return Err(err),
        }
    };
    if !real.starts_with(&root) {
        return Err(escape());
    }
    Ok(missing.into_iter().rev().fold(real, |path, name| path.join(name)))
}

pub fn tool_home(var: &str, user_home: &Path, dir: &str) -> PathBuf {
    std::env::var_os(var).filter(|path| !path.is_empty()).map_or_else(|| user_home.join(dir), PathBuf::from)
}

pub fn home() -> Option<PathBuf> { std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from).or_else(std::env::home_dir) }


pub fn data_dir(app: &str) -> Option<PathBuf> {
    let local = || home().map(|home| home.join(".local").join("share"));
    Some(env_dir("XDG_DATA_HOME").or_else(local).or_else(|| env_dir("APPDATA"))?.join(app))
}

pub fn migrate_data_dir(base: &Path, old: &str, new: &str) -> std::io::Result<bool> {
    let (from, to) = (base.join(old), base.join(new));
    if to.exists() || !from.exists() {
        return Ok(false);
    }
    std::fs::rename(from, to).map(|()| true)
}

fn env_dir(key: &str) -> Option<PathBuf> { std::env::var_os(key).map(PathBuf::from).filter(|path| path.is_absolute()) }

#[cfg(test)]
mod tests;
