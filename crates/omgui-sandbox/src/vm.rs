use crate::provider::{Availability, Availability::*, Machine, Provider, Sandbox, SandboxSpec, WorkspaceMode, now, program};
use crate::SandboxKind;
use omgui_util::error::{Errc, Result, fail};
use omgui_util::exec::{NoWindow, which};
use std::path::Path;
use tokio::process::Command;

const QEMU_BIN: &str = "qemu-system-x86_64";
const MEMORY_MIB: u32 = 512;

fn kvm_available() -> bool {
    std::fs::OpenOptions::new().read(true).write(true).open("/dev/kvm").is_ok()
}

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
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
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

fn qemu_kvm() -> bool { cfg!(all(target_os = "linux", target_arch = "x86_64")) && kvm_available() }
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
    guest_file("Guest disk", &disk).map_err(|e| omgui_util::error::Error::new(Errc::InvalidArgument, e))?;
    // QEMU's -drive option uses a comma separator; double commas are literal.
    let disk = disk.to_str().ok_or_else(|| omgui_util::error::Error::new(Errc::InvalidArgument, "QEMU disk path must be UTF-8"))?.replace(',', ",,");
    let mut cmd = Command::new(program(QEMU_BIN)?);
    let scratch = tempfile::Builder::new().prefix("omgui-qemu-").tempdir()?;
    cmd.no_window().env_clear().args(["-display", "none", "-monitor", "none", "-serial", "stdio", "-no-reboot", "-snapshot", "-m"])
        .env("TMPDIR", scratch.path()).env("TEMP", scratch.path()).env("TMP", scratch.path())
        .arg(spec.options.memory_mib.unwrap_or(MEMORY_MIB).to_string())
        .arg("-smp").arg(spec.options.cpus.unwrap_or(1).to_string())
        .arg("-drive").arg(format!("file={disk},format=raw,if=virtio"))
        .args(["-nic", if spec.options.network == Some(true) { "user,model=virtio-net-pci" } else { "none" }]);
    #[cfg(windows)]
    if let Some(root) = std::env::var_os("SystemRoot") { cmd.env("SystemRoot", root); }
    if qemu_kvm() {
        cmd.args(["-accel", "kvm"]);
    }
    if let Some(kernel) = &m.config.vm_kernel {
        guest_file("Guest kernel", kernel).map_err(|e| omgui_util::error::Error::new(Errc::InvalidArgument, e))?;
        cmd.arg("-kernel").arg(kernel).args(["-append", "root=/dev/vda rw quiet loglevel=0 console=ttyS0"]);
    }
    Ok(Sandbox::process("vm", cmd, WorkspaceMode::Copied, None)?.with_scratch(scratch))
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
async fn firecracker(_: Machine, _: SandboxSpec) -> Result<Sandbox> {
    fail(Errc::Unsupported, "Firecracker needs Linux x86-64 with KVM")
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
async fn firecracker_reply(reader: impl tokio::io::AsyncRead + Unpin, path: &str) -> Result<()> {
    use omgui_util::error::Error;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

    const MAX_HEADERS: u64 = 8 * 1024;
    const MAX_ERROR_BODY: usize = 16 * 1024;
    let invalid = || Error::new(Errc::Protocol, format!("Firecracker {path}: malformed or oversized HTTP response"));
    let mut reader = BufReader::new(reader);
    let mut headers = (&mut reader).take(MAX_HEADERS);
    let mut line = String::new();
    headers.read_line(&mut line).await?;
    let mut status = line.split_whitespace();
    let code = match (status.next(), status.next().and_then(|code| code.parse::<u16>().ok())) {
        (Some("HTTP/1.1" | "HTTP/1.0"), Some(code @ 100..=599)) => code,
        _ => return Err(invalid()),
    };
    let mut content_length = None;
    loop {
        line.clear();
        if headers.read_line(&mut line).await? == 0 { return Err(invalid()); }
        if line == "\r\n" { break; }
        let (name, value) = line.split_once(':').ok_or_else(&invalid)?;
        if name.eq_ignore_ascii_case("content-length") {
            let length: usize = value.trim().parse().map_err(|_| invalid())?;
            if content_length.replace(length).is_some() { return Err(invalid()); }
        }
    }
    // micro_http keeps the connection open. A successful 204 has no body,
    // and for an error we only need the declared diagnostic, never EOF.
    if (200..300).contains(&code) { return Ok(()); }
    let mut body = vec![0; content_length.unwrap_or(0).min(MAX_ERROR_BODY)];
    reader.read_exact(&mut body).await?;
    fail(Errc::Rejected, format!("Firecracker {path}: HTTP {code}: {}", String::from_utf8_lossy(&body)))
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
async fn firecracker(m: Machine, spec: SandboxSpec) -> Result<Sandbox> {
    use omgui_util::error::{Context, Error};
    use serde_json::json;
    use std::path::Path;
    use tokio::io::AsyncWriteExt;

    async fn api(socket: &Path, path: &str, body: serde_json::Value) -> Result<()> {
        let mut connection = tokio::net::UnixStream::connect(socket).await?;
        let body = body.to_string();
        let request = format!("PUT {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        connection.write_all(request.as_bytes()).await?;
        firecracker_reply(connection, path).await
    }

    if spec.options.network == Some(true) {
        return fail(Errc::Unsupported, "firecracker: network access requires a configured guest TAP device");
    }
    let (Some(kernel), Some(image)) = (m.config.firecracker_kernel, m.config.firecracker_rootfs) else {
        return fail(Errc::InvalidArgument, "firecracker: set a guest kernel and a rootfs");
    };
    if !kvm_available() { return fail(Errc::Unsupported, "Firecracker needs access to /dev/kvm"); }
    guest_file("Kernel", &kernel).and_then(|()| guest_file("Root filesystem", &image))
        .map_err(|e| Error::new(Errc::InvalidArgument, e))?;
    let binary = program("firecracker")?;
    // The blocking copy owns its temporary directory, even if the launch future is dropped.
    let run_dir = tokio::task::spawn_blocking(move || -> Result<_> {
        let dir = tempfile::Builder::new().prefix("omgui-fc-").tempdir()?;
        std::fs::copy(&image, dir.path().join("rootfs")).with_context(|| format!("firecracker: copying {}", image.display()))?;
        Ok(dir)
    }).await.map_err(|e| Error::new(Errc::Io, format!("firecracker: copying root filesystem: {e}")))??;
    let (socket, rootfs) = (run_dir.path().join("api.sock"), run_dir.path().join("rootfs"));
    let mut cmd = Command::new(binary);
    cmd.env_clear().arg("--api-sock").arg(&socket);
    let mut sandbox = Sandbox::process("firecracker", cmd, WorkspaceMode::Copied, None)?.with_scratch(run_dir);
    use std::time::Duration;
    let initialized = tokio::time::timeout(Duration::from_secs(10), async {
        while !socket.exists() {
            if let Some(status) = sandbox.try_wait()? {
                return fail(Errc::Io, format!("Firecracker exited before opening its API socket ({status})"));
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let (memory, cpus) = (spec.options.memory_mib.unwrap_or(MEMORY_MIB), spec.options.cpus.unwrap_or(1));
        api(&socket, "/machine-config", json!({ "vcpu_count": cpus, "mem_size_mib": memory })).await?;
        api(&socket, "/boot-source", json!({
            "kernel_image_path": kernel,
            "boot_args": "root=/dev/vda rw quiet loglevel=0 console=ttyS0 reboot=k panic=1 pci=off"
        })).await?;
        api(&socket, "/drives/rootfs", json!({ "drive_id": "rootfs", "path_on_host": rootfs, "is_root_device": true, "is_read_only": false })).await?;
        api(&socket, "/actions", json!({ "action_type": "InstanceStart" })).await
    }).await.unwrap_or_else(|_| fail(Errc::Io, "Firecracker did not configure and start within 10 s"));
    if let Err(error) = initialized {
        sandbox.stop().await?;
        return Err(error);
    }
    Ok(sandbox)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[tokio::test]
    async fn firecracker_reads_complete_replies_without_waiting_for_socket_close() {
        use tokio::io::AsyncWriteExt;
        use tokio::time::{Duration, timeout};

        for (reply, expected_error) in [
            (&b"HTTP/1.1 204 No Content\r\nConnection: keep-alive\r\n\r\n"[..], None),
            (&b"HTTP/1.1 400 Bad Request\r\nConnection: keep-alive\r\nContent-Length: 9\r\n\r\nbad image"[..], Some("HTTP 400: bad image")),
        ] {
            let (reader, mut writer) = tokio::io::duplex(256);
            writer.write_all(reply).await.unwrap();
            let result = timeout(Duration::from_secs(1), firecracker_reply(reader, "/actions")).await
                .expect("a complete response arrives before the connection closes");
            if let Some(message) = expected_error {
                assert!(result.unwrap_err().msg.contains(message));
            } else {
                result.unwrap();
            }
            drop(writer);
        }
    }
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
