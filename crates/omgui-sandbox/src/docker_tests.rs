use super::*;

#[test]
fn windows_docker_probe_explains_daemon_not_running() {
    let offline = fail(Errc::Io, "named pipe refused the connection");
    let error = docker_platform(offline, true, "x86_64").unwrap_err();
    assert_eq!(error.code, Errc::Io);
    assert!(error.msg.contains("not running") && error.msg.contains("start Docker Desktop"), "{error}");
}

#[test]
fn windows_docker_probe_explains_windows_container_mode() {
    let error = docker_platform(Ok("windows x86_64\r\n".into()), true, "x86_64").unwrap_err();
    assert_eq!(error.code, Errc::Unsupported);
    assert!(error.msg.contains("Windows containers") && error.msg.contains("switch to Linux containers"), "{error}");
}

#[test]
fn windows_docker_probe_requires_an_amd64_linux_engine() {
    for info in ["linux x86_64\r\n", "linux amd64"] {
        assert_eq!(docker_platform(Ok(info.into()), true, "x86_64").unwrap(), "linux/amd64");
    }
    let error = docker_platform(Ok("linux aarch64".into()), true, "x86_64").unwrap_err();
    assert_eq!(error.code, Errc::Unsupported);
    assert!(error.msg.contains("linux/amd64"), "{error}");
}

#[test]
fn windows_docker_stub_uses_the_guest_companion_or_an_explicit_override() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("omgui.exe");
    let native = dir.path().join("omgui-sandbox-stub.exe");
    std::fs::write(native, b"MZ").unwrap();
    let error = windows_docker_stub(None, || Ok(exe.clone())).unwrap_err();
    assert_eq!(error.code, Errc::NotFound);
    assert!(error.msg.contains("Linux sandbox stub missing"), "{error}");

    let packaged = dir.path().join(LINUX_STUB);
    let override_path = dir.path().join("my guest stub");
    for path in [&packaged, &override_path] {
        std::fs::File::create(path).unwrap();
    }
    assert_eq!(windows_docker_stub(None, || Ok(exe.clone())).unwrap(), packaged);
    assert_eq!(windows_docker_stub(Some(override_path.clone()), || Ok(exe.clone())).unwrap(), override_path);

    let error = windows_docker_stub(Some(dir.path().join("missing")), || Ok(exe.clone())).unwrap_err();
    assert_eq!(error.code, Errc::NotFound, "a bad override must not fall back to the packaged stub");
    let error = windows_docker_stub(Some(PathBuf::from("relative-stub")), || Ok(exe)).unwrap_err();
    assert_eq!(error.code, Errc::InvalidArgument);
    assert!(error.msg.contains("absolute path"), "{error}");
}

fn valid_elf_fixture() -> Vec<u8> {
    let mut elf = vec![0u8; 120];
    elf[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    elf[16..18].copy_from_slice(&3u16.to_le_bytes());
    elf[18..20].copy_from_slice(&62u16.to_le_bytes());
    elf[20..24].copy_from_slice(&1u32.to_le_bytes());
    elf[24..32].copy_from_slice(&0x1000u64.to_le_bytes());
    elf[32..40].copy_from_slice(&64u64.to_le_bytes());
    elf[54..56].copy_from_slice(&56u16.to_le_bytes());
    elf[56..58].copy_from_slice(&1u16.to_le_bytes());
    elf[64..68].copy_from_slice(&1u32.to_le_bytes());
    elf[72..80].copy_from_slice(&0u64.to_le_bytes());
    elf[96..104].copy_from_slice(&120u64.to_le_bytes());
    elf
}

#[test]
fn windows_docker_stub_rejects_pe_wrong_elf_and_truncation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(LINUX_STUB);
    let elf = valid_elf_fixture();
    std::fs::write(&path, &elf).unwrap();
    validate_windows_docker_stub(&path).unwrap();

    let mut pe = [0; 64];
    pe[..2].copy_from_slice(b"MZ");
    let mut arm = elf.clone();
    arm[18] = 183;
    let mut relocatable = elf.clone();
    relocatable[16] = 1;
    let mut foreign_abi = elf.clone();
    foreign_abi[7] = 9;
    for bad in [&pe[..], &arm, &relocatable, &foreign_abi, &elf[..24]] {
        std::fs::write(&path, bad).unwrap();
        let error = validate_windows_docker_stub(&path).unwrap_err();
        assert_eq!(error.code, Errc::Unsupported);
        assert!(error.msg.contains("x86-64 Linux ELF executable"), "{error}");
    }
}

#[test]
fn windows_docker_stub_mount_preserves_drive_spaces_commas_and_removes_verbatim_prefix() {
    let expected = r#"type=bind,"src=D:\Oh My GUI, Nightly\omgui-sandbox-stub-linux",dst=/opt/omgui/omgui-sandbox-stub,readonly"#;
    for path in [r"D:\Oh My GUI, Nightly\omgui-sandbox-stub-linux", r"\\?\D:\Oh My GUI, Nightly\omgui-sandbox-stub-linux"] {
        assert_eq!(docker_mount(Path::new(path), true).unwrap(), expected);
    }
}

#[test]
fn windows_docker_stub_mount_rejects_unc_shares() {
    for path in [r"\\server\share\omgui-sandbox-stub-linux", r"\\?\UNC\server\share\omgui-sandbox-stub-linux"] {
        let error = docker_mount(Path::new(path), true).unwrap_err();
        assert_eq!(error.code, Errc::Unsupported);
        assert!(error.msg.contains("local drive") && error.msg.contains("UNC"), "{error}");
    }
}

#[test]
fn docker_endpoint_rejects_remote_contexts() {
    for path in ["npipe:////./pipe/docker_engine", "npipe:////./pipe/dockerDesktopLinuxEngine"] {
        validate_docker_endpoint(path, true).unwrap();
    }
    for path in ["npipe:////server/pipe/docker_engine", "npipe:////./pipe/../docker_engine", "npipe:////./pipe/"] {
        let error = validate_docker_endpoint(path, true).unwrap_err();
        assert!(error.msg.contains("local Docker Desktop named pipe"), "{error}");
    }
    for path in ["ssh://example.invalid", "tcp://example.invalid:2375", "tcp://127.0.0.1:2375"] {
        for windows in [false, true] {
            assert_eq!(validate_docker_endpoint(path, windows).unwrap_err().code, Errc::Unsupported);
        }
    }
}

fn spec() -> SandboxSpec {
    SandboxSpec {
        name: "omgui-docker-test".into(),
        workspace: PathBuf::from(r"\\server\share\My Project"),
        env: Vec::new(),
        options: SandboxOptions::default(),
    }
}

fn arg_value<'a>(cmd: &'a std::process::Command, flag: &str) -> Option<&'a str> {
    let mut args = cmd.get_args();
    args.find(|arg| *arg == std::ffi::OsStr::new(flag))?;
    args.next()?.to_str()
}

#[test]
fn docker_create_copies_unc_workspace_without_a_project_bind() {
    let spec = spec();
    let mount = docker_mount(Path::new(r"C:\Program Files\omgui-sandbox-stub-linux"), true).unwrap();
    let mut cmd = std::process::Command::new("docker");
    docker_create(&mut cmd, &SandboxSettings::default(), &spec, &mount).unwrap();
    assert_eq!(arg_value(&cmd, "--mount"), Some(mount.as_str()));
    assert_eq!(arg_value(&cmd, "--workdir"), Some("/workspace"));
    assert_eq!(cmd.get_args().filter(|arg| *arg == std::ffi::OsStr::new("--mount")).count(), 1);
    assert!(!cmd.get_args().any(|arg| arg.to_string_lossy().contains("server")), "the host project path must stay outside Docker: {cmd:?}");
}

#[test]
fn docker_create_enforces_saved_network_deny_and_allows_opt_down() {
    for (enabled, option, expected) in [
        (false, None, "none"), (false, Some(true), "none"), (false, Some(false), "none"),
        (true, None, "bridge"), (true, Some(true), "bridge"), (true, Some(false), "none"),
    ] {
        let config = if enabled { SandboxSettings { docker_network: true, ..SandboxSettings::default() } } else { SandboxSettings::default() };
        let mut spec = spec();
        spec.options.network = option;
        let mut cmd = std::process::Command::new("docker");
        docker_create(&mut cmd, &config, &spec, "stub-mount").unwrap();
        assert_eq!(arg_value(&cmd, "--network"), Some(expected), "setting={enabled}, request={option:?}");
    }
}

#[test]
fn docker_create_uses_a_local_image_override_without_pulling() {
    let mut spec = spec();
    spec.options.image = Some("prepared-image:custom".into());
    let mut cmd = std::process::Command::new("docker");
    docker_create(&mut cmd, &SandboxSettings::default(), &spec, "stub-mount").unwrap();
    assert_eq!(arg_value(&cmd, "--"), Some("prepared-image:custom"));
    assert!(cmd.get_args().any(|arg| arg == std::ffi::OsStr::new("--pull=never")));
}

#[test]
fn windows_docker_stub_rejects_header_only_and_invalid_segments() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(LINUX_STUB);
    let valid = valid_elf_fixture();
    let mut header_only = valid[..64].to_vec();
    header_only[32..40].copy_from_slice(&0u64.to_le_bytes());
    header_only[54..58].copy_from_slice(&[0; 4]);

    let phdr_past_eof = valid[..100].to_vec();
    let mut bad_phentsize = valid.clone();
    bad_phentsize[54..56].copy_from_slice(&32u16.to_le_bytes());
    let mut interp = valid.clone();
    interp[64..68].copy_from_slice(&3u32.to_le_bytes());
    let mut no_load = valid.clone();
    no_load[64..68].copy_from_slice(&0u32.to_le_bytes());
    let mut load_past_eof = valid.clone();
    load_past_eof[96..104].copy_from_slice(&121u64.to_le_bytes());

    for bad in [&header_only, &phdr_past_eof, &bad_phentsize, &interp, &no_load, &load_past_eof] {
        std::fs::write(&path, bad).unwrap();
        let error = validate_windows_docker_stub(&path).unwrap_err();
        assert_eq!(error.code, Errc::Unsupported);
        assert!(error.msg.contains("x86-64 Linux ELF executable"), "{error}");
    }
}
