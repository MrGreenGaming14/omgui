use super::*;
use crate::proto::ExecRequest;
use crate::{StubClient, copy_in, copy_out};
use std::time::Instant;

fn fixture(name: &str) -> PathBuf {
    let path = PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("Set {name} to an absolute disposable fixture path")));
    assert!(path.is_absolute() && path.is_file(), "{name}: {} is not an absolute regular file", path.display());
    path
}

async fn exercise(machine: &Machine, kind: SandboxKind, name: &str, workspace: Option<&Path>) {
    ensure_ready(machine, kind).await.expect("provider prerequisites must be satisfied");
    let temporary = workspace.is_none().then(|| tempfile::Builder::new().prefix("sandbox project ").tempdir().unwrap());
    let workspace = workspace.unwrap_or_else(|| temporary.as_ref().unwrap().path());
    let marker = tempfile::Builder::new().prefix("sandbox test files ").tempdir_in(workspace).unwrap();
    let marker_name = marker.path().file_name().and_then(|name| name.to_str()).unwrap();
    let original = marker.path().join("original.txt");
    std::fs::write(&original, b"host baseline\n").unwrap();
    let spec = SandboxSpec { name: name.into(), workspace: workspace.into(), env: Vec::new(), options: SandboxOptions::default() };
    let mut sandbox = tokio::time::timeout(Duration::from_secs(30), start(machine, kind, spec)).await.expect("provider start timed out").unwrap();
    #[cfg(target_os = "linux")]
    let pid = sandbox.child.as_ref().unwrap().id().unwrap();
    let scratch = sandbox.scratch.as_ref().map(|dir| dir.path().to_path_buf());
    let result = tokio::time::timeout(Duration::from_secs(90), async {
        let client = StubClient::connect(sandbox.channel.take().unwrap()).await?;
        assert_eq!(sandbox.mode, WorkspaceMode::Copied);
        let started = Instant::now();
        let baseline = copy_in(&client, workspace).await?;
        let copy_in_time = started.elapsed();
        let output = client.exec(ExecRequest::shell(
            "cd \"$1\" || exit 90; test \"$(cat original.txt)\" = 'host baseline' || exit 91; printf 'changed in guest\\n' > original.txt; printf 'new in guest\\n' > new.txt; printf 'serial stdout'; printf 'serial stderr' >&2; exit 23", &[marker_name],
        )).await?;
        assert_eq!(output.stdout, b"serial stdout");
        assert_eq!(output.stderr, b"serial stderr");
        assert_eq!(output.status.code, Some(23));
        assert_eq!(std::fs::read(&original).unwrap(), b"host baseline\n");
        assert!(!marker.path().join("new.txt").exists());
        client.run(ExecRequest::shell("set -- /sys/class/net/*; test \"$#\" = 1 && test \"${1##*/}\" = lo", &[])).await?;
        if matches!(kind, SandboxKind::Vm | SandboxKind::Firecracker) {
            client.run(ExecRequest::shell("printf 'ephemeral root write\\n' > /omgui-runtime-verification.txt", &[])).await?;
        }
        let started = Instant::now();
        copy_out(&client, workspace, &baseline).await?;
        if kind == SandboxKind::Docker {
            eprintln!("Docker workspace sync: copy in {:?}; copy out {:?}", copy_in_time, started.elapsed());
        }
        assert_eq!(std::fs::read(&original).unwrap(), b"changed in guest\n");
        assert_eq!(std::fs::read(marker.path().join("new.txt")).unwrap(), b"new in guest\n");
        Ok::<_, Error>(())
    }).await;
    // Tear down without a guest Shutdown request, as happens on a cancelled run.
    sandbox.stop().await.expect("provider teardown");
    #[cfg(target_os = "linux")]
    assert!(!Path::new("/proc").join(pid.to_string()).exists(), "provider process {pid} was not reaped");
    if let Some(scratch) = scratch { assert!(!scratch.exists(), "guest scratch directory survived teardown: {}", scratch.display()); }
    result.expect("waiting for the guest handshake and operations timed out").unwrap();
}

fn docker_fixture() -> Machine {
    let mut machine = Machine::default();
    if cfg!(windows) {
        fixture("OMGUI_SANDBOX_STUB_LINUX");
    } else {
        machine.stub = Some(fixture("OMGUI_SANDBOX_STUB"));
    }
    machine.config.docker_image = std::env::var("OMGUI_TEST_DOCKER_IMAGE").expect("Set OMGUI_TEST_DOCKER_IMAGE to a locally available compatible image");
    machine
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a real local Docker daemon, a local image, and an executable Linux sandbox stub"]
async fn real_provider_docker() {
    let machine = docker_fixture();
    let workspace = std::env::var_os("OMGUI_TEST_DOCKER_SYNC_WORKSPACE").map(PathBuf::from);
    if let Some(path) = &workspace {
        assert!(path.is_absolute() && path.is_dir(), "OMGUI_TEST_DOCKER_SYNC_WORKSPACE must point to an absolute disposable directory");
    }
    let program = program("docker").expect("Docker CLI is required");
    let endpoint = docker_endpoint(&program).await.unwrap();
    let name = omgui_util::text::unique("omgui-test-docker");
    exercise(&machine, SandboxKind::Docker, &name, workspace.as_deref()).await;
    let mut list = Command::from(docker_cmd(&program, &endpoint));
    list.args(["ps", "-a", "--format", "{{.Names}}"]);
    assert!(!command_deadline(list, "Docker cleanup verification").await.unwrap().lines().any(|row| row == name), "the daemon retained the container");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a real local Docker daemon and explicitly tests the container network opt-in"]
async fn real_provider_docker_network_authority() {
    let mut machine = docker_fixture();
    ensure_ready(&machine, SandboxKind::Docker).await.expect("Docker prerequisites");
    let workspace = tempfile::tempdir().unwrap();
    for (enabled, option, expect_bridge) in [(false, Some(true), false), (true, None, true), (true, Some(false), false)] {
        machine.config.docker_network = enabled;
        let spec = SandboxSpec {
            name: omgui_util::text::unique("omgui-test-docker-network"),
            workspace: workspace.path().into(),
            env: Vec::new(),
            options: SandboxOptions { network: option, ..SandboxOptions::default() },
        };
        let mut sandbox = tokio::time::timeout(Duration::from_secs(30), start(&machine, SandboxKind::Docker, spec))
            .await.expect("Docker start timed out").unwrap();
        let result = tokio::time::timeout(Duration::from_secs(15), async {
            let client = StubClient::connect(sandbox.channel.take().unwrap()).await?;
            // Inspect only the local interface names; no connection to an external service.
            client.run(ExecRequest::shell("for iface in /sys/class/net/*; do printf '%s\\n' \"${iface##*/}\"; done", &[])).await
        }).await;
        sandbox.stop().await.expect("Docker teardown");
        let interfaces = result.expect("Docker network check timed out").unwrap();
        let interfaces = String::from_utf8(interfaces).unwrap();
        assert!(interfaces.lines().any(|name| name == "lo"), "expected loopback: {interfaces}");
        assert_eq!(interfaces.lines().any(|name| name != "lo"), expect_bridge, "setting={enabled}, request={option:?}, interfaces={interfaces}");
    }
}

#[cfg(all(feature = "vm", target_os = "linux", target_arch = "x86_64"))]
async fn check_vm(machine: Machine, kind: SandboxKind, raw_disk: &Path) {
    let before = std::fs::metadata(raw_disk).unwrap();
    exercise(&machine, kind, &omgui_util::text::unique("omgui-test-guest"), None).await;
    let after = std::fs::metadata(raw_disk).unwrap();
    assert_eq!((before.len(), before.modified().unwrap()), (after.len(), after.modified().unwrap()), "guest boot and writes must not modify the input disk");
}

#[cfg(all(feature = "vm", target_os = "linux", target_arch = "x86_64"))]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires qemu-system-x86_64 and a disposable raw Linux disk with a serial sandbox stub"]
async fn real_provider_qemu() {
    let disk = fixture("OMGUI_TEST_VM_DISK");
    let mut machine = Machine::default();
    machine.config.vm_disk = Some(disk.clone());
    if std::env::var_os("OMGUI_TEST_VM_KERNEL").is_some() {
        machine.config.vm_kernel = Some(fixture("OMGUI_TEST_VM_KERNEL"));
    }
    check_vm(machine, SandboxKind::Vm, &disk).await;
}

#[cfg(all(feature = "vm", target_os = "linux", target_arch = "x86_64"))]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires Firecracker, accessible KVM, an ELF Linux kernel, and a disposable serial-stub rootfs"]
async fn real_provider_firecracker() {
    let disk = fixture("OMGUI_TEST_FIRECRACKER_ROOTFS");
    let mut machine = Machine::default();
    machine.config.firecracker_kernel = Some(fixture("OMGUI_TEST_FIRECRACKER_KERNEL"));
    machine.config.firecracker_rootfs = Some(disk.clone());
    check_vm(machine, SandboxKind::Firecracker, &disk).await;
}
