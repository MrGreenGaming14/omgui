//! Starting the app build the updater swapped in.

use crate::model::Active;
use crate::stage;
use semver::Version;
use std::path::{Path, PathBuf};

/// The updater's product id for the app itself.
pub const APP: &str = "app";

/// Set on the build the launcher hands off to, so it never hands off again.
pub const HANDOFF_ENV: &str = "OMGUI_UPDATE_HANDOFF";

/// The app executable the updater swapped in, when it is newer than the `running` build:
/// the launcher starts that one instead. `None` when nothing newer is active or the staged
/// payload has no app executable. An older active version (a rollback to the installed
/// build) needs no handoff because the installed build is the one that runs.
pub fn app_handoff(root: &Path, running: &Version) -> Option<PathBuf> {
    let active: Active = omgui_util::fs::read_json(&stage::product_dir(root, APP).join("active.json")).ok()??;
    if active.current <= *running {
        return None;
    }
    let staged = stage::staged(root, APP, &active.current).ok()??;
    let exe = format!("omgui{}", std::env::consts::EXE_SUFFIX);
    omgui_util::fs::confine(&staged.payload(), Path::new(&exe)).ok().filter(|path| path.is_file())
}

#[cfg(test)]
mod tests;
