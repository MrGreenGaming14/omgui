//! VM providers (feature `vm`): Firecracker through its API socket (Linux only) and qemu. The guest init must
//! run the stub on the first serial port.

use crate::provider::{Availability::*, Machine, Provider, Sandbox, SandboxSpec, WorkspaceMode, now, program};
use crate::SandboxKind;
use loa_util::error::{Errc, Result, fail};
use loa_util::exec::which;
use tokio::process::Command;

const QEMU_BIN: &str = if cfg!(target_arch = "aarch64") { "qemu-system-aarch64" } else { "qemu-system-x86_64" };
const MEMORY_MIB: u32 = 512;

fn kvm_available() -> bool {
    std::fs::OpenOptions::new().read(true).write(true).open("/dev/kvm").is_ok()
}

pub(crate) const FIRECRACKER: Provider = Provider {
    kind: SandboxKind::Firecracker,
    offered: |m| cfg!(target_os = "linux") && which("firecracker").is_some() && m.config.firecracker_kernel.is_some() && m.config.firecracker_rootfs.is_some(),
    describe: |_| "a Firecracker microVM without network; the workspace is copied in and out".into(),
    probe: |m| now(match (cfg!(target_os = "linux"), which("firecracker"), kvm_available(), &m.config.firecracker_kernel, &m.config.firecracker_rootfs) {
        (false, ..) => (Unavailable, "Firecracker needs Linux (KVM)".into()),
        (_, None, ..) => (Unavailable, "Firecracker is not installed".into()),
        (_, _, false, ..) => (Unavailable, "/dev/kvm is not accessible".into()),
        (.., Some(k), Some(r)) => (Ready, format!("Kernel {}, rootfs {}", k.display(), r.display())),
        _ => (NotConfigured, "Set a guest kernel and a rootfs whose init runs loa-sandbox-stub on ttyS0".into()),
    }),
    start: |m, spec| Box::pin(firecracker(m, spec)),
};

pub(crate) const QEMU: Provider = Provider {
    kind: SandboxKind::Vm,
    offered: |m| which(QEMU_BIN).is_some() && m.config.vm_disk.is_some(),
    describe: |_| "a qemu virtual machine (options.network to allow network); the workspace is copied in and out".into(),
    probe: |m| now(match (which(QEMU_BIN), &m.config.vm_disk) {
        (None, _) => (Unavailable, format!("{QEMU_BIN} is not installed")),
        (_, None) => (NotConfigured, "Set a guest disk image whose init runs loa-sandbox-stub on the first serial port".into()),
        (_, Some(disk)) => (Ready, format!("Disk {}, {}", disk.display(), if kvm_available() { "KVM accelerated" } else { "without KVM (slow)" })),
    }),
    start: |m, spec| Box::pin(qemu(m, spec)),
};

/// Boots the configured disk with `-snapshot`, so it never changes; a kernel boots with `console=ttyS0 root=/dev/vda rw`.
async fn qemu(m: Machine, spec: SandboxSpec) -> Result<Sandbox> {
    let Some(disk) = m.config.vm_disk else { return fail(Errc::InvalidArgument, "vm: set a guest disk image") };
    let mut cmd = Command::new(program(QEMU_BIN)?);
    cmd.args(["-display", "none", "-monitor", "none", "-serial", "stdio", "-snapshot", "-m"])
        .arg(spec.options.memory_mib.unwrap_or(MEMORY_MIB).to_string())
        .arg("-smp").arg(spec.options.cpus.unwrap_or(1).to_string())
        .arg("-drive").arg(format!("file={},format=raw,if=virtio", disk.display()))
        .args(["-nic", if spec.options.network == Some(true) { "user,model=virtio-net-pci" } else { "none" }]);
    if kvm_available() {
        cmd.args(["-accel", "kvm"]);
    }
    if let Some(kernel) = &m.config.vm_kernel {
        cmd.arg("-kernel").arg(kernel).args(["-append", "console=ttyS0 root=/dev/vda rw"]);
    }
    Sandbox::process("vm", cmd, WorkspaceMode::Copied, None)
}

#[cfg(not(target_os = "linux"))]
async fn firecracker(_: Machine, _: SandboxSpec) -> Result<Sandbox> {
    fail(Errc::Unsupported, "Firecracker needs Linux (KVM)")
}

/// Boots a private copy of the rootfs, so runs never change the configured image and leave nothing behind.
#[cfg(target_os = "linux")]
async fn firecracker(m: Machine, spec: SandboxSpec) -> Result<Sandbox> {
    use loa_util::error::{Context, Error};
    use serde_json::json;
    use std::path::Path;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn api(socket: &Path, path: &str, body: serde_json::Value) -> Result<()> {
        let mut connection = tokio::net::UnixStream::connect(socket).await?;
        let body = body.to_string();
        let request = format!("PUT {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        connection.write_all(request.as_bytes()).await?;
        let mut response = String::new();
        connection.read_to_string(&mut response).await?;
        match response.starts_with("HTTP/1.1 2") || response.starts_with("HTTP/1.0 2") {
            true => Ok(()),
            false => Err(Error::new(Errc::Rejected, format!("firecracker: {path}: {response}"))),
        }
    }

    if spec.options.network == Some(true) {
        return fail(Errc::Unsupported, "firecracker: network access requires a configured guest TAP device");
    }
    let (Some(kernel), Some(image)) = (m.config.firecracker_kernel, m.config.firecracker_rootfs) else {
        return fail(Errc::InvalidArgument, "firecracker: set a guest kernel and a rootfs");
    };
    let binary = program("firecracker")?;
    let run_dir = tempfile::Builder::new().prefix("loa-fc-").tempdir()?.keep();
    let (socket, rootfs) = (run_dir.join("api.sock"), run_dir.join("rootfs"));
    let mut remove = std::process::Command::new("rm");
    remove.arg("-rf").arg("--").arg(&run_dir);
    tokio::fs::copy(&image, &rootfs).await.with_context(|| format!("firecracker: copying {}", image.display()))?;
    let mut cmd = Command::new(binary);
    cmd.arg("--api-sock").arg(&socket);
    let sandbox = Sandbox::process("firecracker", cmd, WorkspaceMode::Copied, Some((remove, None)))?;
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let (memory, cpus) = (spec.options.memory_mib.unwrap_or(MEMORY_MIB), spec.options.cpus.unwrap_or(1));
    api(&socket, "/machine-config", json!({ "vcpu_count": cpus, "mem_size_mib": memory })).await?;
    api(&socket, "/boot-source", json!({ "kernel_image_path": kernel, "boot_args": "console=ttyS0 reboot=k panic=1 pci=off" })).await?;
    api(&socket, "/drives/rootfs", json!({ "drive_id": "rootfs", "path_on_host": rootfs, "is_root_device": true, "is_read_only": false })).await?;
    api(&socket, "/actions", json!({ "action_type": "InstanceStart" })).await?;
    Ok(sandbox)
}
