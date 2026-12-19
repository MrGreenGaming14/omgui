#[path = "platform/vm.rs"]
mod platform;

use platform::{firecracker, kvm_available};
use crate::provider::{Availability, Availability::*, Machine, Provider, Sandbox, SandboxSpec, WorkspaceMode, now, program};
use crate::SandboxKind;
use omgui_util_api::error::{Errc, Result, fail};
use omgui_workload::process::NoWindow;
use omgui_exec::program::which;
use std::path::Path;
use tokio::process::Command;

const QEMU_BIN: &str = "qemu-system-x86_64";
const MEMORY_MIB: u32 = 512;

fn guest_file(label: &str, path: &Path) -> std::result::Result<(), String> {
    if !path.is_absolute() {
        return Err(format!("{label} needs an absolute path: {}", path.display()));
    }
    if !path.is_file() || std::fs::File::open(path).is_err() {
        return Err(format!("{label} is not a readable regular file: {}", path.display()));
    }
    Ok(())
}

fn firecracker_status(m: &Machine) -> (Availability, String) {
    if !platform::KVM_HOST {
        return (Unavailable, "Firecracker needs a Linux x86-64 host with KVM".into());
    }
    if which("firecracker").is_none() { return (Unavailable, "Firecracker is not installed".into()); }
    if !kvm_available() { return (Unavailable, "/dev/kvm is not accessible".into()); }
    let (Some(kernel), Some(rootfs)) = (&m.config.firecracker_kernel, &m.config.firecracker_rootfs) else {
        return (NotConfigured, "Set a Linux kernel and a raw root filesystem that starts the sandbox stub on ttyS0".into());
    };
    match guest_file("Kernel", kernel).and_then(|()| guest_file("Root filesystem", rootfs)) {
        Ok(()) => (Ready, "Firecracker and guest files available; guest boot and serial stub are checked on use".into()),
        Err(detail) => (NotConfigured, detail),
    }
}

fn qemu_status(m: &Machine) -> (Availability, String) {
    if which(QEMU_BIN).is_none() { return (Unavailable, format!("{QEMU_BIN} is not installed")); }
    let Some(disk) = &m.config.vm_disk else {
        return (NotConfigured, "Set a raw x86-64 Linux guest disk that starts the sandbox stub on ttyS0".into());
    };
    match guest_file("Guest disk", disk)
        .and_then(|()| m.config.vm_kernel.as_ref().map_or(Ok(()), |kernel| guest_file("Guest kernel", kernel)))
    {
        Ok(()) => (Ready, format!("QEMU ({}) and guest files available; guest boot and serial stub are checked on use",
            if qemu_kvm() { "KVM" } else { "software emulation" })),
        Err(detail) => (NotConfigured, detail),
    }
}

fn qemu_kvm() -> bool { platform::KVM_HOST && kvm_available() }
pub(crate) const FIRECRACKER: Provider = Provider {
    kind: SandboxKind::Firecracker,
    offered: |m| firecracker_status(m).0 == Ready,
    describe: |_| "a Firecracker microVM without network; the workspace is copied in and out".into(),
    probe: |m| now(firecracker_status(&m)),
    start: |m, spec| Box::pin(firecracker(m, spec)),
};

pub(crate) const QEMU: Provider = Provider {
    kind: SandboxKind::Vm,
    offered: |m| qemu_status(m).0 == Ready,
    describe: |_| "a QEMU virtual machine; the workspace is copied in and out".into(),
    probe: |m| now(qemu_status(&m)),
    start: |m, spec| Box::pin(qemu(m, spec)),
};

async fn qemu(m: Machine, spec: SandboxSpec) -> Result<Sandbox> {
    let Some(disk) = m.config.vm_disk else { return fail(Errc::InvalidArgument, "vm: set a guest disk image") };
    guest_file("Guest disk", &disk).map_err(|e| omgui_util_api::error::err(Errc::InvalidArgument, e))?;
    let disk = disk.to_str().ok_or_else(|| omgui_util_api::error::err(Errc::InvalidArgument, "QEMU disk path must be UTF-8"))?.replace(',', ",,");
    let mut cmd = platform::qemu_command(&program(QEMU_BIN)?);
    let scratch = tempfile::Builder::new().prefix("omgui-qemu-").tempdir()?;
    cmd.args(["-display", "none", "-monitor", "none", "-serial", "stdio", "-no-reboot", "-snapshot", "-m"])
        .env("TMPDIR", scratch.path()).env("TEMP", scratch.path()).env("TMP", scratch.path())
        .arg(spec.options.memory_mib.unwrap_or(MEMORY_MIB).to_string())
        .arg("-smp").arg(spec.options.cpus.unwrap_or(1).to_string())
        .arg("-drive").arg(format!("file={disk},format=raw,if=virtio"))
        .args(["-nic", if spec.options.network == Some(true) { "user,model=virtio-net-pci" } else { "none" }]);
    if qemu_kvm() {
        cmd.args(["-accel", "kvm"]);
    }
    if let Some(kernel) = &m.config.vm_kernel {
        guest_file("Guest kernel", kernel).map_err(|e| omgui_util_api::error::err(Errc::InvalidArgument, e))?;
        cmd.arg("-kernel").arg(kernel).args(["-append", "root=/dev/vda rw quiet loglevel=0 console=ttyS0"]);
    }
    Ok(Sandbox::process("vm", cmd, WorkspaceMode::Copied, None)?.with_scratch(scratch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vm_guest_paths_refuse_missing_files_and_directories() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("guest disk.raw");
        assert!(guest_file("Guest disk", &image).is_err());
        assert!(guest_file("Guest disk", dir.path()).is_err());
        assert!(guest_file("Guest disk", Path::new("fixtures/guest.raw")).is_err());
        std::fs::write(&image, b"header").unwrap();
        assert!(guest_file("Guest disk", &image).is_ok(), "a regular file is a prerequisite, not proof it boots");
    }
}
