use super::{Draft, SandboxSettings};

#[test]
fn sandbox_settings_stay_readable_after_edits() {
    let mut draft = Draft::of(&SandboxSettings::default());
    for (key, value) in [("ssh.hosts", "a, b c"), ("docker.image", " "), ("vm.disk", "/disk.img")] { *draft.values.get_mut(key).unwrap() = value.into(); }
    let saved = draft.config();
    assert_eq!(Draft::of(&saved).config(), saved);
    assert_eq!(saved.ssh_hosts, ["a", "b", "c"]);
    assert_eq!(saved.vm_disk, Some("/disk.img".into()));
    assert_eq!(saved.docker_image, SandboxSettings::default().docker_image);
}
