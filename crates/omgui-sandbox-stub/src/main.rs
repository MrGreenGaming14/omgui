mod platform;

use platform::{Killer, Proc, command, exit_signal, spawn, wait};
use omgui_sandbox::proto::{self, ExecRequest, ExitStatus, Request, Response};
use omgui_util_api::LockExt;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{self as sys, Stdio};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const CHUNK: usize = 32 * 1024;

#[derive(Clone)]
struct Out(Arc<Mutex<io::Stdout>>);

impl Out {
    fn send(&self, response: &Response) {
        let frame = proto::frame(response);
        let mut out = self.0.locked();
        let _ = out.write_all(&frame).and_then(|()| out.flush());
    }
}

type Running = Arc<Mutex<HashMap<u32, Killer>>>;

struct Spawned {
    proc: Proc,
    killer: Killer,
    stdin: Option<sys::ChildStdin>,
    stdout: Option<sys::ChildStdout>,
    stderr: Option<sys::ChildStderr>,
}

struct Stub {
    root: PathBuf,
    out: Out,
    running: Running,
}

impl Stub {
    fn exec(&self, id: u32, exec: ExecRequest) -> io::Result<()> {
        let ExecRequest { argv, cwd, env, stdin, timeout_ms } = exec;
        let mut cmd = command(&argv)?;
        cmd.current_dir(cwd.map_or_else(|| self.root.clone(), |cwd| self.root.join(cwd)))
            .envs(env).stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
        let Spawned { mut proc, killer, stdin: child_stdin, stdout, stderr } = spawn(cmd)?;
        self.running.locked().insert(id, killer.clone());
        if let (Some(data), Some(mut pipe)) = (stdin, child_stdin) {
            thread::spawn(move || pipe.write_all(&data));
        }
        let stdout = stdout.map(|pipe| pump(pipe, self.out.clone(), id, false));
        let stderr = stderr.map(|pipe| pump(pipe, self.out.clone(), id, true));
        let (out, running) = (self.out.clone(), Arc::clone(&self.running));
        thread::spawn(move || {
            let (status, timed_out) = watchdog(&mut proc, &killer, timeout_ms);
            stdout.into_iter().chain(stderr).for_each(|pump| drop(pump.join()));
            running.locked().remove(&id);
            out.send(&match status {
                Ok(s) => Response::Exit { id, status: ExitStatus { code: s.code(), signal: exit_signal(&s), timed_out } },
                Err(e) => Response::Error { id, message: format!("wait: {e}") },
            });
        });
        Ok(())
    }
}

fn pump(mut pipe: impl Read + Send + 'static, out: Out, id: u32, stderr: bool) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut buf = vec![0; CHUNK];
        loop {
            match pipe.read(&mut buf) {
                Ok(0) => return,
                Ok(n) if stderr => out.send(&Response::Stderr { id, data: buf[..n].to_vec() }),
                Ok(n) => out.send(&Response::Stdout { id, data: buf[..n].to_vec() }),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return,
            }
        }
    })
}

fn watchdog(proc: &mut Proc, killer: &Killer, timeout_ms: Option<u64>) -> (io::Result<sys::ExitStatus>, bool) {
    let finished = Arc::new((Mutex::new(false), Condvar::new()));
    let timer = timeout_ms.map(|ms| {
        let (finished, killer) = (Arc::clone(&finished), killer.clone());
        thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_millis(ms);
            let (done, wake) = &*finished;
            let mut done = done.locked();
            while !*done {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    killer.kill();
                    return true;
                }
                done = wake.wait_timeout(done, left).unwrap_or_else(PoisonError::into_inner).0;
            }
            false
        })
    });
    let status = wait(proc, killer);
    *finished.0.locked() = true;
    finished.1.notify_all();
    (status, timer.is_some_and(|t| t.join().unwrap_or(false)))
}

fn main() {
    let root = std::env::args_os().nth(1).map(PathBuf::from);
    let root = root.unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")));
    let out = Out(Arc::new(Mutex::new(io::stdout())));
    if proto::write_hello(&mut *out.0.locked()).is_err() {
        sys::exit(1);
    }
    let stub = Stub { root, out, running: Running::default() };
    let (mut stdin, mut buf) = (io::stdin().lock(), Vec::new());
    while let Ok(true) = proto::read_frame(&mut stdin, &mut buf) {
        let Ok(Request::Exec { id, exec }) = proto::decode(&buf) else { break };
        if let Err(e) = stub.exec(id, exec) {
            stub.out.send(&Response::Error { id, message: format!("spawn: {e}") });
        }
    }
    stub.running.locked().values().for_each(Killer::kill);
    sys::exit(0);
}
