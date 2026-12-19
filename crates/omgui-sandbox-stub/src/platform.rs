use super::{Spawned, io, sys};
#[cfg(windows)]
use super::{Arc, Duration, LockExt, Mutex, thread};
#[cfg(unix)]
use std::os::unix::process::{CommandExt, ExitStatusExt};
#[cfg(windows)]
use process_wrap::std::{ChildWrapper, CommandWrap, JobObject};

#[cfg(unix)]
#[derive(Clone)]
pub(super) struct Killer(i32);

#[cfg(unix)]
pub(super) type Proc = sys::Child;

#[cfg(unix)]
impl Killer {
    pub(super) fn kill(&self) {
        unsafe { libc::kill(-self.0, libc::SIGKILL) };
    }
}

#[cfg(unix)]
pub(super) fn command(argv: &[String]) -> io::Result<sys::Command> {
    let (program, args) = argv.split_first().ok_or_else(|| io::Error::other("empty argv"))?;
    let mut cmd = sys::Command::new(program);
    cmd.args(args);
    Ok(cmd)
}

#[cfg(unix)]
pub(super) fn spawn(mut cmd: sys::Command) -> io::Result<Spawned> {
    cmd.process_group(0);
    let mut child = cmd.spawn()?;
    let killer = Killer(i32::try_from(child.id()).unwrap_or(i32::MAX));
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    Ok(Spawned { proc: child, killer, stdin, stdout, stderr })
}

#[cfg(unix)]
pub(super) fn wait(proc: &mut Proc, _: &Killer) -> io::Result<sys::ExitStatus> { proc.wait() }

#[cfg(unix)]
pub(super) fn exit_signal(status: &sys::ExitStatus) -> Option<i32> { status.signal() }

#[cfg(windows)]
#[derive(Clone)]
pub(super) struct Killer(Arc<Mutex<Box<dyn ChildWrapper>>>);

#[cfg(windows)]
pub(super) type Proc = Killer;

#[cfg(windows)]
impl Killer {
    pub(super) fn kill(&self) {
        let _ = self.0.locked().start_kill();
    }
}

#[cfg(windows)]
pub(super) fn command(argv: &[String]) -> io::Result<sys::Command> {
    use std::os::windows::process::CommandExt;
    match argv {
        [sh, c, script, _] if sh == "/bin/sh" && c == "-c" => {
            let mut cmd = sys::Command::new("cmd");
            cmd.args(["/S", "/C"]).raw_arg(format!("\"{script}\""));
            Ok(cmd)
        }
        [sh, c, rest @ ..] if sh == "/bin/sh" && c == "-c" => {
            let sh = omgui_exec::program::posix_sh().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "this request needs Git for Windows (sh.exe)"))?;
            let mut cmd = sys::Command::new(sh);
            cmd.arg("-c").args(rest);
            Ok(cmd)
        }
        [program, args @ ..] => {
            let mut cmd = sys::Command::new(program);
            cmd.args(args);
            Ok(cmd)
        }
        [] => Err(io::Error::other("empty argv")),
    }
}

#[cfg(windows)]
pub(super) fn spawn(cmd: sys::Command) -> io::Result<Spawned> {
    let mut child = CommandWrap::from(cmd).wrap(JobObject).spawn()?;
    let (stdin, stdout, stderr) = (child.stdin().take(), child.stdout().take(), child.stderr().take());
    let killer = Killer(Arc::new(Mutex::new(child)));
    Ok(Spawned { proc: killer.clone(), killer, stdin, stdout, stderr })
}

#[cfg(windows)]
pub(super) fn wait(proc: &mut Proc, killer: &Killer) -> io::Result<sys::ExitStatus> {
    let status = loop {
        if let Some(status) = proc.0.locked().try_wait()? {
            break status;
        }
        thread::sleep(Duration::from_millis(5));
    };
    killer.kill();
    Ok(status)
}

#[cfg(not(unix))]
pub(super) fn exit_signal(_: &sys::ExitStatus) -> Option<i32> { None }
