use super::*;
use crate::stage::{MANIFEST_FILE, StagedManifest};
use omgui_util::fs::write_json_atomic;

fn v(s: &str) -> Version { Version::parse(s).unwrap() }

fn stage(root: &Path, version: &str, with_exe: bool) {
    let dir = stage::product_dir(root, APP).join(version);
    std::fs::create_dir_all(dir.join("payload")).unwrap();
    let manifest = StagedManifest { product: APP.into(), version: v(version), artifact_name: "omgui-linux-x64.tar.gz".into(), sha256: String::new(), size: 0, signature_name: None, attestation_name: None, format: None };
    write_json_atomic(&dir.join(MANIFEST_FILE), &manifest).unwrap();
    if with_exe { std::fs::write(dir.join("payload").join(format!("omgui{}", std::env::consts::EXE_SUFFIX)), b"").unwrap() }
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
