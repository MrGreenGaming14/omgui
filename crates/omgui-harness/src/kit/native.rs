use omgui_util_api::error::Result;
use omgui_core_api::{Dom, PatchSink};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeSession {
    pub harness: &'static str,
    pub path: PathBuf,
    pub project: Option<String>,
    pub title: Option<String>,
    pub modified: i64,
    pub size: u64,
}

pub trait NativeCodec {
    fn import(path: &Path, sink: &dyn PatchSink) -> Result<()>;
    fn export(dom: &Dom, out: &Path) -> Result<()>;
    fn discover(home: &Path) -> Vec<NativeSession>;
}

impl NativeSession {
    pub fn at(harness: &'static str, path: PathBuf, project: Option<String>, title: Option<String>) -> Option<Self> {
        let meta = std::fs::metadata(&path).ok()?;
        Some(Self { harness, path, project, title, modified: modified_ms(&meta), size: meta.len() })
    }
}

pub fn modified_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified().map_or(0, omgui_util_api::time::ms_of)
}

pub fn tool_home(var: &str, user_home: &Path, dir: &str) -> PathBuf {
    std::env::var_os(var).filter(|path| !path.is_empty()).map_or_else(|| user_home.join(dir), PathBuf::from)
}

pub fn walk(dir: &Path, depth: usize, keep: &dyn Fn(&str) -> bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        match entry.file_type() {
            Ok(t) if t.is_dir() && depth > 0 => out.extend(walk(&entry.path(), depth - 1, keep)),
            Ok(t) if t.is_file() && depth == 0 && keep(&entry.file_name().to_string_lossy()) => out.push(entry.path()),
            _ => {}
        }
    }
    out
}

pub fn parent_name(path: &Path) -> Option<String> {
    path.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned())
}
