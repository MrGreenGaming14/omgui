use std::fs;
use std::path::{Path, PathBuf};

use omgui_util::error::{Context, Errc, Error, Result};
use semver::Version;
use serde::Deserialize;

/// These loose archives are the Linux and Windows x64 desktop releases. Their
/// root executable also serves as the handoff target for older installed launchers.
pub const ELECTRON_RELEASE_SUPPORTED: bool = cfg!(all(target_arch = "x86_64", any(target_os = "linux", windows)));

#[derive(Deserialize)]
struct Package {
    version: Version,
    main: String,
}

pub(crate) fn executable(payload: &Path, version: &Version) -> Result<PathBuf> {
    let invalid = |reason: &str| Error::new(Errc::Corrupt, format!("Electron release {version}: {reason}"));
    let suffix = std::env::consts::EXE_SUFFIX;
    let file = |name: &str, executable: bool| -> Result<PathBuf> {
        let path = omgui_util::fs::confine(payload, Path::new(name)).context(name)?;
        let meta = fs::symlink_metadata(payload.join(name)).context(name)?;
        if !meta.is_file() || meta.len() == 0 {
            return Err(invalid(&format!("{name} is not a nonempty regular file")));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if executable && meta.permissions().mode() & 0o100 == 0 {
                return Err(invalid(&format!("{name} is not executable")));
            }
        }
        #[cfg(not(unix))]
        let _ = executable;
        Ok(path)
    };
    let manifest = file("resources/app/package.json", false)
        .map_err(|err| invalid(&format!("no Electron package manifest ({err})")))?;
    let package: Package = omgui_util::fs::read_json(&manifest)?.ok_or_else(|| invalid("missing Electron package manifest"))?;
    if package.version != *version || package.main != "dist/main.cjs" {
        return Err(invalid("package version or entry point does not match the release"));
    }
    // Keep these lists in step with the archive check in scripts/stage-release.sh. The release
    // job runs real_archive_is_accepted_by_the_updater against every staged archive.
    for name in ["omgui-bridge", "omgui-netd", "omgui-sandbox-stub"] {
        file(&format!("{name}{suffix}"), true)?;
    }
    for name in [
        "icudtl.dat", "resources.pak", "locales/en-US.pak",
        "resources/app/dist/main.cjs", "resources/app/dist/preload.cjs", "resources/app/dist/renderer/index.html",
        "resources/app/dist/renderer/index.js",
        "resources/app/dist/web/index.html", "resources/app/dist/web/index.js", "resources/app/dist/web/index.css",
        "resources/app/dist/web/manifest.webmanifest", "resources/app/dist/web/icon-192.png", "resources/app/dist/web/icon-512.png",
        "resources/app/native/omgui_app.node",
    ] {
        file(name, false)?;
    }
    #[cfg(target_os = "linux")]
    for name in ["chrome-sandbox", "chrome_crashpad_handler"] {
        file(name, true)?;
    }
    file(&format!("omgui{suffix}"), true)
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "requires the local release archive produced by scripts/stage-release.sh"]
    fn real_archive_is_accepted_by_the_updater() {
        let archive = std::env::var_os("OMGUI_TEST_RELEASE_ARCHIVE").unwrap();
        let output = tempfile::tempdir().unwrap();
        let payload = output.path().join("payload");
        crate::unpack::unpack(crate::model::ArchiveFormat::TarGz, std::path::Path::new(&archive), &payload).unwrap();
        let version = semver::Version::parse(env!("CARGO_PKG_VERSION")).unwrap();
        super::executable(&payload, &version).unwrap();
    }
}
