use std::fmt;
use std::fs::File;
use std::io;
use std::net::Shutdown;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use rustix::fs::{FileType, fcntl_getfl, fstat};
use rustix::net::sockopt::set_socket_nosigpipe;

use super::super::helper::helper_path;
use super::wire::{Channel, DiffKind, MAX_REPLY, MAX_REQUEST, Reply, Request, protocol};

pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffError {
    Refused(String),
    RootRefused(String),
    Failed(String),
    Closed,
    Other(String),
}

impl fmt::Display for DiffError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(message) => write!(f, "Git metadata and files must be stored inside the project without redirects: {message}"),
            Self::RootRefused(message) => write!(f, "Could not open the project without redirects: {message}"),
            Self::Failed(message) => write!(f, "The project diff helper failed: {message}"),
            Self::Closed => f.write_str("The project directory is closed."),
            Self::Other(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for DiffError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffEntry {
    pub name: String,
    pub kind: DiffKind,
}

enum Answer<T> {
    Found(T),
    Missing,
    Refused(String),
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
struct GateState {
    busy: bool,
    started: bool,
}

#[derive(Default)]
struct Gate {
    state: Mutex<GateState>,
    free: Condvar,
}

struct Turn<'gate> {
    gate: &'gate Gate,
    started: bool,
}

impl Gate {
    fn enter(&self, deadline: Instant) -> Option<Turn<'_>> {
        let mut state = locked(&self.state);
        while state.busy {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            state = self.free.wait_timeout(state, left).unwrap_or_else(PoisonError::into_inner).0;
        }
        state.busy = true;
        Some(Turn { gate: self, started: state.started })
    }
}

impl Turn<'_> {
    fn started(&mut self) {
        self.started = true;
        locked(&self.gate.state).started = true;
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        locked(&self.gate.state).busy = false;
        self.gate.free.notify_one();
    }
}

struct Lifecycle {
    stream: Mutex<Option<Arc<UnixStream>>>,
    reason: OnceLock<DiffError>,
    child: Mutex<Option<Child>>,
}

impl Lifecycle {
    fn stream(&self) -> Option<Arc<UnixStream>> {
        locked(&self.stream).clone()
    }

    fn terminate(&self, reason: DiffError) -> DiffError {
        let _ = self.reason.set(reason);
        if let Some(stream) = locked(&self.stream).take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        if let Some(mut child) = locked(&self.child).take() {
            let _ = child.kill();
            thread::spawn(move || child.wait());
        }
        self.reason.get().cloned().expect("terminate records a reason")
    }
}

pub struct DiffSession {
    gate: Gate,
    startup: Instant,
    life: Lifecycle,
}

impl DiffSession {
    pub fn open(root: &Path) -> Result<Self, DiffError> {
        Self::open_with_helper(&helper_path().map_err(|error| DiffError::Failed(error.to_string()))?, root)
    }

    pub fn open_with_helper(helper: &Path, root: &Path) -> Result<Self, DiffError> {
        let root = root.to_str().ok_or_else(|| DiffError::RootRefused("the path is not valid UTF-8".into()))?.to_owned();
        let failed = |error: io::Error| DiffError::Failed(error.to_string());
        let (ours, theirs) = UnixStream::pair().map_err(failed)?;
        set_socket_nosigpipe(&ours, true).map_err(|error| failed(error.into()))?;
        ours.set_nonblocking(true).map_err(failed)?;
        let child = Command::new(helper)
            .arg("--diff")
            .env_clear()
            .stdin(Stdio::from(OwnedFd::from(theirs)))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(failed)?;
        let startup = Instant::now() + REQUEST_TIMEOUT;
        let sent = Channel::new(ours.as_fd(), Some(startup)).send_frame(&Request::Start { root }, MAX_REQUEST);
        let session = Self {
            gate: Gate::default(),
            startup,
            life: Lifecycle { stream: Mutex::new(Some(Arc::new(ours))), reason: OnceLock::new(), child: Mutex::new(Some(child)) },
        };
        sent.map_err(|error| session.fail(error))?;
        Ok(session)
    }

    pub fn close(&self) {
        self.life.terminate(DiffError::Closed);
    }

    pub fn directory(&self, segments: Vec<String>, deadline: Instant) -> Result<bool, DiffError> {
        let found = self.exchange(deadline, |channel| {
            channel.send_frame(&Request::Directory { segments }, MAX_REQUEST)?;
            match reply(channel)? {
                Reply::Ok => Ok(Answer::Found(())),
                other => terminal(other),
            }
        })?;
        Ok(found.is_some())
    }

    pub fn list(&self, segments: Vec<String>, limit: usize, deadline: Instant) -> Result<Vec<DiffEntry>, DiffError> {
        let entries = self.exchange(deadline, |channel| {
            channel.send_frame(&Request::List { segments, limit }, MAX_REQUEST)?;
            let mut entries = Vec::new();
            let mut first = true;
            loop {
                match reply(channel)? {
                    Reply::Rows { rows, more } => {
                        if more && rows.is_empty() {
                            return Err(protocol("empty listing batch"));
                        }
                        for row in rows {
                            if !valid_name(&row.name) {
                                return Err(protocol("invalid file name"));
                            }
                            entries.push(DiffEntry { name: row.name, kind: row.kind });
                        }
                        if entries.len() > limit {
                            return Err(protocol("listing exceeds its limit"));
                        }
                        if !more {
                            return Ok(Answer::Found(entries));
                        }
                    }
                    other if first => return terminal(other),
                    _ => return Err(protocol("unexpected reply in a listing")),
                }
                first = false;
            }
        })?;
        Ok(entries.unwrap_or_default())
    }

    pub fn open_file(&self, segments: Vec<String>, deadline: Instant) -> Result<Option<File>, DiffError> {
        self.exchange(deadline, |channel| {
            channel.send_frame(&Request::Open { segments }, MAX_REQUEST)?;
            match reply(channel)? {
                Reply::Ok => {
                    let fd = channel.recv_marker()?;
                    readable_file(&fd)?;
                    Ok(Answer::Found(File::from(fd)))
                }
                other => terminal(other),
            }
        })
    }

    fn exchange<T>(&self, deadline: Instant, run: impl FnOnce(&Channel<'_>) -> io::Result<Answer<T>>) -> Result<Option<T>, DiffError> {
        let waiting = || DiffError::Failed("timed out waiting for an earlier request".into());
        let mut turn = self.gate.enter(deadline).ok_or_else(|| self.life.reason.get().cloned().unwrap_or_else(waiting))?;
        if let Some(reason) = self.life.reason.get() {
            return Err(reason.clone());
        }
        let Some(stream) = self.life.stream() else { return Err(self.life.terminate(DiffError::Closed)) };
        if Instant::now() >= deadline {
            return Err(waiting());
        }
        if !turn.started {
            let channel = Channel::new(stream.as_fd(), Some(self.startup.min(deadline)));
            match channel.recv_frame::<Reply>(MAX_REPLY) {
                Ok(Some(Reply::Ready)) => turn.started(),
                Ok(Some(Reply::RootRefused { message })) => return Err(self.life.terminate(DiffError::RootRefused(message))),
                Ok(Some(Reply::Failed { message })) => return Err(self.life.terminate(DiffError::Failed(message))),
                Ok(_) => return Err(self.fail(protocol("unexpected startup reply"))),
                Err(error) => return Err(self.fail(error)),
            }
        }
        let channel = Channel::new(stream.as_fd(), Some(deadline));
        match run(&channel) {
            Ok(Answer::Found(value)) => Ok(Some(value)),
            Ok(Answer::Missing) => Ok(None),
            Ok(Answer::Refused(message)) => Err(DiffError::Refused(message)),
            Err(error) => Err(self.fail(error)),
        }
    }

    fn fail(&self, error: io::Error) -> DiffError {
        self.life.terminate(DiffError::Failed(error.to_string()))
    }
}

impl Drop for DiffSession {
    fn drop(&mut self) {
        self.close();
    }
}

fn reply(channel: &Channel<'_>) -> io::Result<Reply> {
    channel.recv_frame(MAX_REPLY)?.ok_or_else(|| io::ErrorKind::UnexpectedEof.into())
}

fn terminal<T>(reply: Reply) -> io::Result<Answer<T>> {
    match reply {
        Reply::Missing => Ok(Answer::Missing),
        Reply::Refused { message } => Ok(Answer::Refused(message)),
        _ => Err(protocol("unexpected reply")),
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 255 && name != "." && name != ".." && !name.contains(['/', '\0'])
}

fn readable_file(fd: &OwnedFd) -> io::Result<()> {
    if FileType::from_raw_mode(fstat(fd)?.st_mode) != FileType::RegularFile {
        return Err(protocol("descriptor is not a regular file"));
    }
    let flags = fcntl_getfl(fd)?.bits() as libc::c_int;
    if flags & libc::O_ACCMODE != libc::O_RDONLY || flags & (libc::O_EVTONLY | libc::O_EXEC) != 0 {
        return Err(protocol("descriptor is not read-only"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs::{self, Permissions};
    use std::io::IoSlice;
    use std::mem::MaybeUninit;
    use std::os::fd::{BorrowedFd, FromRawFd};
    use std::os::unix::fs::PermissionsExt;

    use rustix::fs::{Mode, OFlags, open};
    use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};

    use super::super::wire::{Channel, MAX_REPLY, MAX_REQUEST, Reply, Request};
    use super::*;

    const SCENARIO: &str = "OMGUI_FAKE_DIFF_HELPER";

    const ACK: &str = "OMGUI_FAKE_DIFF_ACK";

    fn session(scenario: &str) -> (tempfile::TempDir, DiffSession) {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-helper");
        let exe = std::env::current_exe().unwrap();
        fs::write(&script, format!(
            "#!/bin/sh\nexport {SCENARIO}={scenario}\nexport {ACK}='{}'\nexec '{}' --exact platform::diff::client::tests::fake_helper --ignored --test-threads=1 -q\n",
            dir.path().join("ack").display(),
            exe.display(),
        )).unwrap();
        fs::set_permissions(&script, Permissions::from_mode(0o755)).unwrap();
        let session = DiffSession::open_with_helper(&script, &dir.path().canonicalize().unwrap()).unwrap();
        (dir, session)
    }

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    fn await_request(dir: &tempfile::TempDir) {
        let started = Instant::now();
        while !dir.path().join("ack").exists() {
            assert!(started.elapsed() < Duration::from_secs(5), "the fake helper never received the request");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn failed(result: Result<impl fmt::Debug, DiffError>) -> DiffError {
        let error = result.unwrap_err();
        assert!(matches!(error, DiffError::Failed(_)), "{error:?}");
        error
    }

    #[test]
    fn a_split_length_prefix_is_one_valid_frame_and_the_session_continues() {
        let (_dir, session) = session("split");
        assert!(session.directory(vec![], soon()).unwrap());
        assert!(session.directory(vec!["docs".into()], soon()).unwrap());
    }

    #[test]
    fn malformed_replies_end_the_session_and_later_requests_keep_the_reason() {
        for scenario in ["oversize", "json", "eof", "framefd", "die"] {
            let (_dir, session) = session(scenario);
            let error = failed(session.directory(vec![], soon()));
            assert_eq!(session.directory(vec![], soon()).unwrap_err(), error, "{scenario}");
        }
    }

    #[test]
    fn only_one_readable_regular_file_descriptor_is_accepted() {
        for scenario in ["nomarker", "twofds", "dirfd", "writefd", "evtonly"] {
            let (_dir, session) = session(scenario);
            let error = failed(session.open_file(vec!["file".into()], soon()));
            assert_eq!(session.open_file(vec!["file".into()], soon()).unwrap_err(), error, "{scenario}");
        }
        let (_dir, session) = session("readable");
        let file = session.open_file(vec!["file".into()], soon()).unwrap().unwrap();
        assert!(!super::super::read_limited(&file, 1 << 30).unwrap().is_empty());
    }

    #[test]
    fn a_listing_spread_over_several_batches_is_returned_whole_and_in_order() {
        let (_dir, session) = session("batches");
        let names: Vec<String> = session.list(vec![], 3, soon()).unwrap().into_iter().map(|entry| entry.name).collect();
        assert_eq!(names, ["a", "b", "c"]);
        assert!(session.directory(vec![], soon()).unwrap(), "the session continues after a split listing");
    }

    #[test]
    fn listings_reject_empty_partial_batches_rows_over_the_limit_and_invalid_names() {
        for scenario in ["emptybatch", "overlimit", "badname"] {
            let (_dir, session) = session(scenario);
            failed(session.list(vec![], 3, soon()));
        }
    }

    #[test]
    fn startup_failures_and_stalls_fail_within_the_deadline() {
        for scenario in ["exit", "silent", "stall"] {
            let (_dir, session) = session(scenario);
            let started = Instant::now();
            let error = failed(session.directory(vec![], Instant::now() + Duration::from_millis(300)));
            assert!(started.elapsed() < Duration::from_secs(3), "{scenario}: {error}");
        }
    }

    #[test]
    fn rejected_descriptors_are_closed() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "platform::diff::client::tests::count_descriptors", "--ignored", "--test-threads=1", "--nocapture"])
            .env(COUNT, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains("1 passed"), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
    }

    const COUNT: &str = "OMGUI_DIFF_COUNT_DESCRIPTORS";

    #[test]
    #[ignore = "counts this process's descriptors alone from rejected_descriptors_are_closed"]
    fn count_descriptors() {
        if std::env::var_os(COUNT).is_none() {
            return;
        }
        let open = || fs::read_dir("/dev/fd").unwrap().count();
        let before = open();
        for scenario in ["twofds", "framefd", "dirfd", "writefd", "evtonly"] {
            let (_dir, session) = session(scenario);
            let _ = session.open_file(vec!["file".into()], soon());
            let _ = session.directory(vec![], soon());
            drop(session);
        }
        assert_eq!(open(), before);
    }

    #[test]
    fn a_short_request_queued_behind_a_stalled_one_times_out_on_its_own_deadline() {
        let (dir, session) = session("stall");
        let session = Arc::new(session);
        let stalled = thread::spawn({
            let session = session.clone();
            move || session.list(vec![], 10, Instant::now() + Duration::from_secs(30))
        });
        await_request(&dir);
        let started = Instant::now();
        failed(session.directory(vec![], Instant::now() + Duration::from_millis(300)));
        assert!(started.elapsed() < Duration::from_secs(2));
        session.close();
        assert_eq!(stalled.join().unwrap().unwrap_err(), DiffError::Closed);
    }

    #[test]
    fn close_interrupts_a_stalled_request_and_reaps_the_helper() {
        let (dir, session) = session("stall");
        let socket = Arc::downgrade(&session.life.stream().unwrap());
        let pid = session.life.child.lock().unwrap().as_ref().unwrap().id() as libc::pid_t;
        let session = Arc::new(session);
        let pending = thread::spawn({
            let session = session.clone();
            move || session.list(vec![], 10, Instant::now() + Duration::from_secs(30))
        });
        await_request(&dir);
        let started = Instant::now();
        session.close();
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(pending.join().unwrap().unwrap_err(), DiffError::Closed);
        assert!(socket.upgrade().is_none(), "a closed session still holds its socket");
        let reaping = Instant::now();
        while unsafe { libc::kill(pid, 0) } == 0 {
            assert!(reaping.elapsed() < Duration::from_secs(5), "the helper was not killed and reaped");
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
        assert_eq!(session.directory(vec![], soon()).unwrap_err(), DiffError::Closed);
    }

    fn marker(socket: &OwnedFd, fds: &[BorrowedFd<'_>]) {
        let mut space = [MaybeUninit::<u8>::uninit(); rustix::cmsg_space!(ScmRights(2))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        assert!(control.push(SendAncillaryMessage::ScmRights(fds)));
        sendmsg(socket, &[IoSlice::new(b"F")], &mut control, SendFlags::empty()).unwrap();
    }

    #[test]
    #[ignore = "plays a misbehaving diff helper for the other tests in this module"]
    fn fake_helper() {
        let Ok(scenario) = std::env::var(SCENARIO) else { return };
        let socket = unsafe { OwnedFd::from_raw_fd(0) };
        let channel = Channel::new(socket.as_fd(), None);
        let raw = |bytes: &[u8]| assert_eq!(rustix::io::write(&socket, bytes).unwrap(), bytes.len());
        let Some(Request::Start { .. }) = channel.recv_frame(MAX_REQUEST).unwrap() else { panic!("expected start") };
        match scenario.as_str() {
            "exit" => return,
            "silent" => thread::sleep(Duration::from_secs(30)),
            _ => channel.send_frame(&Reply::Ready, MAX_REPLY).unwrap(),
        }
        let exe = File::open(std::env::current_exe().unwrap()).unwrap();
        while let Some(request) = channel.recv_frame::<Request>(MAX_REQUEST).unwrap() {
            let ok = br#"{"status":"ok"}"#;
            match scenario.as_str() {
                "split" => {
                    let length = (ok.len() as u32).to_be_bytes();
                    raw(&length[..2]);
                    thread::sleep(Duration::from_millis(50));
                    raw(&length[2..]);
                    raw(ok);
                    continue;
                }
                "readable" => {
                    channel.send_frame(&Reply::Ok, MAX_REPLY).unwrap();
                    marker(&socket, &[exe.as_fd()]);
                    continue;
                }
                "oversize" => raw(&(MAX_REPLY as u32 + 1).to_be_bytes()),
                "json" => {
                    raw(&3u32.to_be_bytes());
                    raw(b"xyz");
                }
                "eof" => raw(&[0, 0, 0, 10, b'{']),
                "framefd" => {
                    let mut space = [MaybeUninit::<u8>::uninit(); rustix::cmsg_space!(ScmRights(1))];
                    let mut control = SendAncillaryBuffer::new(&mut space);
                    let fds = [exe.as_fd()];
                    assert!(control.push(SendAncillaryMessage::ScmRights(&fds)));
                    let length = (ok.len() as u32).to_be_bytes();
                    sendmsg(&socket, &[IoSlice::new(&length)], &mut control, SendFlags::empty()).unwrap();
                    raw(ok);
                }
                "nomarker" => channel.send_frame(&Reply::Ok, MAX_REPLY).unwrap(),
                "twofds" => {
                    channel.send_frame(&Reply::Ok, MAX_REPLY).unwrap();
                    marker(&socket, &[exe.as_fd(), exe.as_fd()]);
                }
                "dirfd" | "writefd" | "evtonly" => {
                    let (path, flags) = match scenario.as_str() {
                        "dirfd" => ("/".into(), OFlags::RDONLY | OFlags::DIRECTORY),
                        "writefd" => (std::env::temp_dir().join(format!("omgui-fake-diff-{}", std::process::id())), OFlags::WRONLY | OFlags::CREATE),
                        _ => (std::env::current_exe().unwrap(), OFlags::from_bits_retain(libc::O_EVTONLY as _)),
                    };
                    let fd = open(&path, flags | OFlags::CLOEXEC, Mode::from_raw_mode(0o600)).unwrap();
                    channel.send_frame(&Reply::Ok, MAX_REPLY).unwrap();
                    marker(&socket, &[fd.as_fd()]);
                    if scenario == "writefd" {
                        let _ = fs::remove_file(path);
                    }
                }
                "emptybatch" => channel.send_payload(br#"{"status":"rows","rows":[],"more":true}"#, MAX_REPLY).unwrap(),
                "batches" => {
                    channel.send_payload(br#"{"status":"rows","rows":[{"name":"a","kind":"file"},{"name":"b","kind":"link"}],"more":true}"#, MAX_REPLY).unwrap();
                    channel.send_payload(br#"{"status":"rows","rows":[{"name":"c","kind":"special"}],"more":false}"#, MAX_REPLY).unwrap();
                    let Some(Request::Directory { .. }) = channel.recv_frame(MAX_REQUEST).unwrap() else { panic!("expected directory") };
                    channel.send_frame(&Reply::Ok, MAX_REPLY).unwrap();
                }
                "badname" => channel.send_payload(br#"{"status":"rows","rows":[{"name":"../escape","kind":"file"}],"more":false}"#, MAX_REPLY).unwrap(),
                "overlimit" => {
                    let rows = |more: bool| format!(r#"{{"status":"rows","rows":[{{"name":"a","kind":"file"}},{{"name":"b","kind":"file"}}],"more":{more}}}"#);
                    channel.send_payload(rows(true).as_bytes(), MAX_REPLY).unwrap();
                    channel.send_payload(rows(false).as_bytes(), MAX_REPLY).unwrap();
                }
                "stall" => {
                    fs::write(std::env::var(ACK).unwrap(), "").unwrap();
                    thread::sleep(Duration::from_secs(30));
                }
                "die" => {}
                other => panic!("unknown scenario {other}: {request:?}"),
            }
            return;
        }
    }
}
