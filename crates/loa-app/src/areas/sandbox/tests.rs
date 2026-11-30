use super::{Draft, SandboxConfig};

#[test]
fn sandbox_settings_stay_readable_after_edits() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sandbox.json");
    let mut draft = Draft::of(&SandboxConfig::default());
    for (key, value) in [("ssh.hosts", "a, b c"), ("docker.image", " "), ("vm.disk", "/disk.img")] {
        draft.edit(key, value.into());
    }
    let config = draft.config();
    config.save(&file).unwrap();
    let saved = SandboxConfig::load(&file).unwrap();
    assert_eq!(saved, config);
    assert_eq!(saved.ssh_hosts, ["a", "b", "c"]);
    assert_eq!(saved.vm_disk, Some("/disk.img".into()));
    assert_eq!(saved.docker_image, SandboxConfig::default().docker_image);
}
