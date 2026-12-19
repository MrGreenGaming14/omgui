#![cfg(target_os = "linux")]

use super::*;
use crate::proto::ExecRequest;
use crate::{StubClient, copy_in, copy_out};

fn machine() -> Machine {
    Machine { config: omgui_settings::app::default_sandbox(), stub: None, peers: None }
}

fn fixture(name: &str) -> PathBuf {
    let path = PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("Set {name} to an absolute disposable fixture path")));
    assert!(path.is_absolute() && path.is_file(), "{name}: {} is not an absolute regular file", path.display());
    path
}

async fn exercise(machine: &Machine, kind: SandboxKind, name: &str) {
    ensure_ready(machine, kind).await.expect("provider prerequisites must be satisfied");
    let workspace = tempfile::tempdir().unwrap();
    let original = workspace.path().join("original.txt");
    std::fs::write(&original, b"host baseline\n").unwrap();
    let spec = SandboxSpec { name: name.into(), workspace: workspace.path().into(), env: Vec::new(), options: SandboxOptions::default() };
    let mut sandbox = tokio::time::timeout(Duration::from_secs(30), start(machine, kind, spec)).await.expect("provider start timed out").unwrap();
    let pid = sandbox.child.as_ref().unwrap().id().unwrap();
    let scratch = sandbox.scratch.as_ref().map(|dir| dir.path().to_path_buf());
    let result = tokio::time::timeout(Duration::from_secs(90), async {
        let client = StubClient::connect(sandbox.channel.take().unwrap()).await?;
        assert_eq!(sandbox.mode, WorkspaceMode::Copied);
        let baseline = copy_in(&client, workspace.path()).await?;
        let output = client.exec(ExecRequest::shell(
            "test \"$(cat original.txt)\" = 'host baseline' || exit 91; printf 'changed in guest\\n' > original.txt; printf 'new in guest\\n' > new.txt; printf 'serial stdout'; printf 'serial stderr' >&2; exit 23", &[],
        )).await?;
        assert_eq!(output.stdout, b"serial stdout");
        assert_eq!(output.stderr, b"serial stderr");
        assert_eq!(output.status.code, Some(23));
        assert_eq!(std::fs::read(&original).unwrap(), b"host baseline\n");
        assert!(!workspace.path().join("new.txt").exists());
        client.run(ExecRequest::shell("set -- /sys/class/net/*; test \"$#\" = 1 && test \"${1##*/}\" = lo", &[])).await?;
        if matches!(kind, SandboxKind::Vm | SandboxKind::Firecracker) {
            client.run(ExecRequest::shell("printf 'ephemeral root write\\n' > /omgui-runtime-verification.txt", &[])).await?;
        }
        copy_out(&client, workspace.path(), &baseline).await?;
        assert_eq!(std::fs::read(&original).unwrap(), b"changed in guest\n");
        assert_eq!(std::fs::read(workspace.path().join("new.txt")).unwrap(), b"new in guest\n");
        Ok::<_, Error>(())
    }).await;
    sandbox.stop().await.expect("provider teardown");
    assert!(!Path::new("/proc").join(pid.to_string()).exists(), "provider process {pid} was not reaped");
    if let Some(scratch) = scratch { assert!(!scratch.exists(), "guest scratch directory survived teardown: {}", scratch.display()); }
    result.expect("waiting for the guest handshake and operations timed out").unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a real local Docker daemon, a local image, and an executable Linux sandbox stub"]
async fn real_provider_docker() {
    let mut machine = Machine { stub: Some(fixture("OMGUI_SANDBOX_STUB")), ..machine() };
    machine.config.docker_image = std::env::var("OMGUI_TEST_DOCKER_IMAGE").expect("Set OMGUI_TEST_DOCKER_IMAGE to a locally available compatible image");
    let program = program("docker").expect("Docker CLI is required");
    let endpoint = docker_endpoint(&program).await.unwrap();
    let name = omgui_util::text::unique("omgui-test-docker");
    exercise(&machine, SandboxKind::Docker, &name).await;
    let mut list = Command::from(docker_cmd(&program, &endpoint));
    list.args(["ps", "-a", "--format", "{{.Names}}"]);
    assert!(!command_deadline(list, "Docker cleanup verification").await.unwrap().lines().any(|row| row == name), "the daemon retained the container");
}

#[cfg(all(feature = "vm", target_arch = "x86_64"))]
async fn check_vm(machine: Machine, kind: SandboxKind, raw_disk: &Path) {
    let before = std::fs::metadata(raw_disk).unwrap();
    exercise(&machine, kind, &omgui_util::text::unique("omgui-test-guest")).await;
    let after = std::fs::metadata(raw_disk).unwrap();
    assert_eq!((before.len(), before.modified().unwrap()), (after.len(), after.modified().unwrap()), "guest boot and writes must not modify the input disk");
}

#[cfg(all(feature = "vm", target_arch = "x86_64"))]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires qemu-system-x86_64 and a disposable raw Linux disk with a serial sandbox stub"]
async fn real_provider_qemu() {
    let disk = fixture("OMGUI_TEST_VM_DISK");
    let mut machine = machine();
    machine.config.vm_disk = Some(disk.clone());
    if std::env::var_os("OMGUI_TEST_VM_KERNEL").is_some() {
        machine.config.vm_kernel = Some(fixture("OMGUI_TEST_VM_KERNEL"));
    }
    check_vm(machine, SandboxKind::Vm, &disk).await;
}

#[cfg(all(feature = "vm", target_arch = "x86_64"))]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires Firecracker, accessible KVM, an ELF Linux kernel, and a disposable serial-stub rootfs"]
async fn real_provider_firecracker() {
    let disk = fixture("OMGUI_TEST_FIRECRACKER_ROOTFS");
    let mut machine = machine();
    machine.config.firecracker_kernel = Some(fixture("OMGUI_TEST_FIRECRACKER_KERNEL"));
    machine.config.firecracker_rootfs = Some(disk.clone());
    check_vm(machine, SandboxKind::Firecracker, &disk).await;
}
