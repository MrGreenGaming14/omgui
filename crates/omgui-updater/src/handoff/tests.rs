use super::*;
use crate::model::ArchiveFormat;
use crate::stage::{MANIFEST_FILE, StagedManifest};
use omgui_util::fs::write_json_atomic;
use sha2::{Digest, Sha256};

fn v(s: &str) -> Version { Version::parse(s).unwrap() }

fn stage(root: &Path, version: &str, with_exe: bool) {
    let dir = stage::product_dir(root, APP).join(version);
    let payload = dir.join("payload");
    let artifacts = dir.join("artifact");
    std::fs::create_dir_all(&payload).unwrap();
    std::fs::create_dir_all(&artifacts).unwrap();
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
    if with_exe {
        let name = format!("omgui{}", std::env::consts::EXE_SUFFIX);
        let data = b"fixture";
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o755);
        header.set_size(data.len() as u64);
        header.set_cksum();
        tar.append_data(&mut header, &name, data.as_slice()).unwrap();
        let path = payload.join(&name);
        std::fs::write(&path, data).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let archive = tar.into_inner().unwrap().finish().unwrap();
    let artifact_name = "omgui-linux-x64.tar.gz";
    std::fs::write(artifacts.join(artifact_name), &archive).unwrap();
    let manifest = StagedManifest {
        product: APP.into(),
        version: v(version),
        artifact_name: artifact_name.into(),
        sha256: hex::encode(Sha256::digest(&archive)),
        size: archive.len() as u64,
        signature_name: None,
        attestation_name: None,
        format: Some(ArchiveFormat::TarGz),
    };
    write_json_atomic(&dir.join(MANIFEST_FILE), &manifest).unwrap();
}

fn activate(root: &Path, current: &str) {
    write_json_atomic(&stage::product_dir(root, APP).join("active.json"), &Active { current: v(current), previous: Some(v("0.1.0")), restored_from: None }).unwrap();
}

#[test]
fn hands_off_only_to_a_newer_staged_app_build() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    assert_eq!(app_handoff(root, &v("0.1.0")), None, "nothing swapped in");

    stage(root, "0.1.1-nightly.7", true);
    activate(root, "0.1.1-nightly.7");
    let exe = app_handoff(root, &v("0.1.0")).expect("a newer nightly is active");
    assert!(exe.ends_with(format!("0.1.1-nightly.7/payload/omgui{}", std::env::consts::EXE_SUFFIX)), "{}", exe.display());
    assert_eq!(app_handoff(root, &v("0.1.1-nightly.7")), None, "the active build is the one running");
    assert_eq!(app_handoff(root, &v("0.1.1")), None, "a newer build installed by hand wins");

    stage(root, "0.1.1-nightly.8", false);
    activate(root, "0.1.1-nightly.8");
    assert_eq!(app_handoff(root, &v("0.1.0")), None, "a payload without the app executable");
}

#[test]
fn rejects_a_tampered_or_incomplete_staged_payload() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    stage(root, "0.1.1-nightly.9", true);
    activate(root, "0.1.1-nightly.9");
    let exe = app_handoff(root, &v("0.1.0")).expect("the staged build starts");
    std::fs::write(&exe, b"tampered").unwrap();
    assert_eq!(app_handoff(root, &v("0.1.0")), None, "a rewritten executable is not launched");
    let extra = exe.parent().unwrap().join("injected");
    std::fs::write(&extra, b"void 0").unwrap();
    assert_eq!(app_handoff(root, &v("0.1.0")), None, "an extra payload file is not launched");

    stage(root, "0.1.1-nightly.10", true);
    activate(root, "0.1.1-nightly.10");
    let artifact = stage::product_dir(root, APP).join("0.1.1-nightly.10/artifact/omgui-linux-x64.tar.gz");
    std::fs::write(&artifact, b"replaced").unwrap();
    assert_eq!(app_handoff(root, &v("0.1.0")), None, "an archive that does not match the manifest is not launched");
    std::fs::remove_file(&artifact).unwrap();
    assert_eq!(app_handoff(root, &v("0.1.0")), None, "a missing archive is not launched");
}
