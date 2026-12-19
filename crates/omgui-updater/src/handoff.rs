use crate::model::Active;
use crate::stage;
use semver::Version;
use std::path::{Path, PathBuf};

pub const APP: &str = "app";

pub const HANDOFF_ENV: &str = "OMGUI_UPDATE_HANDOFF";

pub fn app_handoff(root: &Path, running: &Version) -> Option<PathBuf> {
    let active: Active = omgui_util::fs::read_json(&stage::product_dir(root, APP).join("active.json")).ok()??;
    if active.current <= *running {
        return None;
    }
    let staged = stage::staged(root, APP, &active.current).ok()??;
    stage::verify_archive(&staged).ok()?;
    stage::verify_payload(&staged).ok()?;
    let exe = format!("omgui{}", std::env::consts::EXE_SUFFIX);
    omgui_util::fs::confine(&staged.payload(), Path::new(&exe)).ok().filter(|path| path.is_file())
}

#[cfg(test)]
mod tests;
