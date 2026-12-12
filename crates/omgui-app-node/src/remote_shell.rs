//! Remote shells over the `omgui-remote` SSH transport. Shells live in the
//! workspace, not in a window, so a reloaded or detached tile reattaches to them.
//! Nothing here starts a local process: every shell is a login shell on a
//! configured remote host.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_app::Application;
use omgui_remote::{HostKeyChange, Prompt, RemoteService, ShellRead, ShellWriter};
use omgui_settings::app::{ConfigStore, RemoteHost};
use omgui_util::LockExt;
use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;

use crate::operation_error;
use crate::runtime::{Lease, blocking};

/// Scrollback kept per shell; older output is dropped and reported as truncated.
const SCROLLBACK: usize = 64 * 1024;
const MAX_SHELLS: usize = 8;
const MAX_INPUT: usize = 16 * 1024;
const DEFAULT_COLS: u16 = 120;
const DEFAULT_ROWS: u16 = 32;

#[derive(Default)]
pub(crate) struct Slot {
    shells: Mutex<Shells>,
    /// Configured entries, configured names and load problems, so status polling never re-runs `ssh -G`.
    hosts: Mutex<Option<(BTreeMap<String, RemoteHost>, Vec<String>, Vec<String>)>>,
}

#[derive(Default)]
struct Shells {
    next: u64,
    open: BTreeMap<u64, Arc<Entry>>,
}

struct Entry {
    host: String,
    output: Mutex<Output>,
    writer: AsyncMutex<Option<ShellWriter>>,
    task: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum State {
    Connecting,
    Running,
    Exited(Option<u32>),
    Failed(String),
}

/// A bounded scrollback addressed by absolute byte offsets, so several viewers
/// can follow one shell and a reattached viewer learns what it missed.
#[derive(Debug)]
struct Output {
    state: State,
    bytes: VecDeque<u8>,
    /// Absolute offset of `bytes[0]`.
    base: u64,
}

impl Output {
    fn new() -> Self { Self { state: State::Connecting, bytes: VecDeque::new(), base: 0 } }

    fn end(&self) -> u64 { self.base + self.bytes.len() as u64 }

    fn push(&mut self, data: &[u8]) {
        let data = &data[data.len().saturating_sub(SCROLLBACK)..];
        let overflow = (self.bytes.len() + data.len()).saturating_sub(SCROLLBACK);
        self.bytes.drain(..overflow);
        self.base += overflow as u64;
        self.bytes.extend(data);
    }

    /// Text after `cursor`, stopping before an incomplete UTF-8 sequence at the end.
    fn read(&self, cursor: u64) -> (String, u64, bool) {
        let truncated = cursor < self.base;
        let start = cursor.clamp(self.base, self.end());
        let skip = usize::try_from(start - self.base).unwrap_or(usize::MAX);
        let (front, back) = self.bytes.as_slices();
        let mut tail = Vec::with_capacity(self.bytes.len() - skip);
        if skip < front.len() {
            tail.extend_from_slice(&front[skip..]);
            tail.extend_from_slice(back);
        } else {
            tail.extend_from_slice(&back[skip - front.len()..]);
        }
        // A dropped prefix can start inside a character; skip its continuation bytes.
        let lead = if truncated { tail.iter().take(3).take_while(|byte| *byte & 0xC0 == 0x80).count() } else { 0 };
        let end = complete_prefix(&tail);
        let text = String::from_utf8_lossy(&tail[lead.min(end)..end]).into_owned();
        (text, start + end as u64, truncated)
    }
}

/// Length of `bytes` without a trailing, still incomplete UTF-8 sequence.
fn complete_prefix(bytes: &[u8]) -> usize {
    for back in 1..=bytes.len().min(3) {
        let byte = bytes[bytes.len() - back];
        if byte & 0xC0 == 0x80 { continue; }
        let width = match byte { 0xF0..=0xF7 => 4, 0xE0..=0xEF => 3, 0xC0..=0xDF => 2, _ => 1 };
        return if width > back { bytes.len() - back } else { bytes.len() };
    }
    bytes.len()
}

impl Entry {
    fn set(&self, state: State) {
        let mut output = self.output.locked();
        if !matches!(output.state, State::Exited(_) | State::Failed(_)) { output.state = state; }
    }

    async fn close(&self) {
        if let Some(task) = self.task.locked().take() { task.abort(); }
        if let Some(mut writer) = self.writer.lock().await.take() {
            let _ = writer.close().await;
        }
        self.set(State::Exited(None));
    }
}

impl Slot {
    pub(crate) async fn close_all(&self) {
        let open = std::mem::take(&mut self.shells.locked().open);
        for entry in open.into_values() { entry.close().await; }
    }

    fn get(&self, id: &str) -> Result<Arc<Entry>> {
        let id = parse_id(id)?;
        self.shells.locked().open.get(&id).cloned().ok_or_else(|| Error::from_reason("This remote shell is closed"))
    }
}

fn invalid(message: &str) -> Error { Error::new(Status::InvalidArg, message.to_owned()) }

fn parse_id(id: &str) -> Result<u64> {
    id.parse().ok().filter(|id| *id > 0).ok_or_else(|| invalid("Invalid remote shell id"))
}

/// The one audited SSH service the workspace's Tools tile also uses.
async fn service(lease: &Lease, app: &Application) -> Result<Arc<RemoteService>> {
    let runtime = lease.tools();
    let netd = lease.netd().clone();
    let data = lease.data_dir().to_path_buf();
    let app = app.clone();
    blocking(move || runtime.remote_service(&data, &netd, &app).map_err(Error::from_reason)).await
}

/// The configured entries and their names; reading the config runs no SSH helpers.
async fn configured_hosts(lease: &Lease) -> Result<(BTreeMap<String, RemoteHost>, Vec<String>)> {
    let data = lease.data_dir().to_path_buf();
    blocking(move || {
        let hosts = ConfigStore::in_dir(&data).load().map_err(|error| operation_error("Read remote hosts", error))?.remote_hosts;
        let names = hosts.keys().cloned().collect();
        Ok((hosts, names))
    }).await
}

/// Resolve hosts for a connection, reusing the cache unless the config changed or `force` is set.
async fn hosts(lease: &Lease, force: bool) -> Result<(Vec<String>, Vec<String>)> {
    let (configured, _) = configured_hosts(lease).await?;
    let cached = lease.remote_shells().hosts.locked().clone();
    if !force
        && cached.as_ref().is_some_and(|(cached_config, _, _)| cached_config == &configured)
    {
        let (_, names, problems) = cached.unwrap();
        return Ok((names, problems));
    }
    let loaded = reload_hosts(lease).await?;
    *lease.remote_shells().hosts.locked() = Some((configured, loaded.0.clone(), loaded.1.clone()));
    Ok(loaded)
}

/// Reload the configured hosts through the workspace runtime, so an edit and an open share one
/// publication lock and no earlier resolution can overwrite a later one.
async fn reload_hosts(lease: &Lease) -> Result<(Vec<String>, Vec<String>)> {
    let data = lease.data_dir().to_path_buf();
    let runtime = lease.tools();
    blocking(move || {
        let entries = ConfigStore::in_dir(&data).load().map_err(|error| operation_error("Read remote hosts", error))?.remote_hosts;
        let refresh = runtime.refresh_hosts(&data, &entries, true);
        Ok((refresh.names, refresh.problems))
    }).await
}

fn state_json(entry: &Entry) -> Value {
    let output = entry.output.locked();
    let (state, message) = match &output.state {
        State::Connecting => ("connecting", None),
        State::Running => ("running", None),
        State::Exited(Some(code)) => ("exited", Some(format!("The shell on {} exited with code {code}.", entry.host))),
        State::Exited(None) => ("exited", Some(format!("The shell on {} closed.", entry.host))),
        State::Failed(error) => ("failed", Some(error.clone())),
    };
    json!({ "state": state, "message": message })
}

fn host_prompts(app: &Application) -> Vec<Value> {
    app.pending_host_prompts().into_iter().filter_map(|view| match view.prompt {
        Prompt::HostKey(prompt) => Some(json!({
            "id": view.id.to_string(),
            "host": prompt.host,
            "hostname": prompt.hostname,
            "port": prompt.port,
            "keyType": prompt.key_type,
            "fingerprint": prompt.fingerprint,
            "changed": matches!(prompt.change, HostKeyChange::Changed { .. }),
        })),
        Prompt::Approval(_) | Prompt::LocalApproval(_) => None,
    }).collect()
}

fn to_json(value: &Value) -> Result<String> {
    serde_json::to_string(value).map_err(|error| operation_error("Serialize remote shells", error))
}

/// Configured hosts, open shells, and host keys waiting for the user's decision.
#[napi]
async fn remote_shell_state(data_dir: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.load().await?.clone();
    // Status is read-only: list configured names without resolving hosts through SSH helpers.
    let (configured, hosts) = configured_hosts(&lease).await?;
    let problems = lease.remote_shells().hosts.locked().clone()
        .filter(|(cached, _, _)| cached == &configured)
        .map_or_else(Vec::new, |(_, _, problems)| problems);
    let shells: Vec<Value> = lease.remote_shells().shells.locked().open.iter().map(|(id, entry)| {
        let mut row = state_json(entry);
        row["id"] = Value::String(id.to_string());
        row["host"] = Value::String(entry.host.clone());
        row
    }).collect();
    to_json(&json!({ "hosts": hosts, "problems": problems, "shells": shells, "hostKeys": host_prompts(&app) }))
}

/// Start a login shell on a configured host. Connecting continues in the
/// background so a host key prompt can be answered while it waits.
#[napi]
async fn remote_shell_open(data_dir: String, host: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.load().await?.clone();
    let service = service(&lease, &app).await?;
    hosts(&lease, false).await?;
    if service.hosts().get(&host).is_none() {
        hosts(&lease, true).await?;
        if service.hosts().get(&host).is_none() {
            return Err(invalid("Choose a configured remote host"));
        }
    }
    let entry = Arc::new(Entry { host: host.clone(), output: Mutex::new(Output::new()), writer: AsyncMutex::new(None), task: Mutex::new(None) });
    let id = {
        let mut shells = lease.remote_shells().shells.locked();
        if shells.open.len() >= MAX_SHELLS {
            return Err(Error::from_reason("Close a remote shell before opening another"));
        }
        shells.next += 1;
        let id = shells.next;
        shells.open.insert(id, Arc::clone(&entry));
        id
    };
    let running = Arc::clone(&entry);
    let task = tokio::spawn(async move {
        let shell = match service.open_shell(&host, DEFAULT_COLS, DEFAULT_ROWS).await {
            Ok(shell) => shell,
            Err(error) => return running.set(State::Failed(format!("Remote host {host}: {}", error.msg))),
        };
        let mut reader = shell.reader;
        *running.writer.lock().await = Some(shell.writer);
        running.set(State::Running);
        loop {
            match reader.read().await {
                ShellRead::Data(bytes) => running.output.locked().push(&bytes),
                ShellRead::Closed { exit_status } => return running.set(State::Exited(exit_status)),
            }
        }
    });
    *entry.task.locked() = Some(task);
    Ok(id.to_string())
}

/// Output after `cursor`, the next cursor, and whether older output was dropped.
#[napi]
async fn remote_shell_read(data_dir: String, id: String, cursor: i64) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let entry = lease.remote_shells().get(&id)?;
    let cursor = u64::try_from(cursor).map_err(|_| invalid("Invalid remote shell cursor"))?;
    let (output, next, truncated) = entry.output.locked().read(cursor);
    let mut row = state_json(&entry);
    row["output"] = Value::String(output);
    row["cursor"] = json!(next);
    row["truncated"] = Value::Bool(truncated);
    to_json(&row)
}

/// Send keyboard input. A line of text ends with a carriage return, like Enter.
#[napi]
async fn remote_shell_write(data_dir: String, id: String, input: String) -> Result<()> {
    if input.is_empty() || input.len() > MAX_INPUT {
        return Err(invalid("Remote shell input must be between 1 byte and 16 KiB"));
    }
    let lease = Lease::acquire(data_dir).await?;
    let entry = lease.remote_shells().get(&id)?;
    let mut writer = entry.writer.lock().await;
    let writer = writer.as_mut().ok_or_else(|| Error::from_reason("The remote shell isn't connected"))?;
    writer.write(Bytes::from(input)).await.map_err(|error| operation_error("Send to remote shell", error))
}

#[napi]
async fn remote_shell_close(data_dir: String, id: String) -> Result<()> {
    let lease = Lease::acquire(data_dir).await?;
    let id = parse_id(&id)?;
    let entry = lease.remote_shells().shells.locked().open.remove(&id);
    if let Some(entry) = entry { entry.close().await; }
    Ok(())
}

/// Trust or reject a remote host key. Only host key prompts are answered here.
#[napi]
async fn remote_shell_answer_host_key(data_dir: String, prompt: String, trust: bool) -> Result<()> {
    let prompt: u64 = prompt.parse().map_err(|_| invalid("Invalid host key prompt"))?;
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.load().await?.clone();
    let waiting = app.pending_host_prompts().into_iter().any(|view| view.id == prompt && matches!(view.prompt, Prompt::HostKey(_)));
    if !waiting {
        return Err(Error::from_reason("This host key question is no longer waiting"));
    }
    let value = if trust { omgui_app::host_prompts::TRUST } else { omgui_app::host_prompts::REJECT };
    app.answer_host_prompt(prompt, value).await.map_err(|error| operation_error("Answer host key", error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_host::{install_local, response, with_workspace};

    #[tokio::test]
    async fn a_reattached_tile_can_finish_reading_and_dismiss_an_exited_shell() {
        with_workspace(async |dir| {
            install_local(dir, &omgui_trust::NodeIdentity::generate().unwrap()).await;
            // Retained output needs no live SSH transport. IDs must survive a JS round trip.
            let id = (1_u64 << 53) + 1;
            let mut output = Output::new();
            output.push("first\nlast é\n".as_bytes());
            output.state = State::Exited(Some(17));
            let entry = Entry {
                host: "build".into(), output: Mutex::new(output),
                writer: AsyncMutex::new(None), task: Mutex::new(None),
            };
            let lease = Lease::acquire(dir.into()).await.unwrap();
            lease.remote_shells().shells.locked().open.insert(id, Arc::new(entry));
            drop(lease);

            let state = response(remote_shell_state(dir.into()).await);
            let shell = &state["shells"][0];
            assert_eq!(shell["host"], "build");
            assert_eq!(shell["state"], "exited");
            assert!(shell["message"].as_str().unwrap().contains("code 17"));
            assert_eq!(shell["id"], id.to_string());
            let id = shell["id"].as_str().unwrap();
            let page = response(remote_shell_read(dir.into(), id.into(), 6).await);
            assert_eq!(page["output"], "last é\n");
            assert_eq!(page["cursor"], 14);
            assert_eq!(page["truncated"], false);
            assert_eq!(remote_shell_read(dir.into(), id.into(), -1).await.unwrap_err().status, Status::InvalidArg);
            let error = remote_shell_write(dir.into(), id.into(), "input\r".into()).await.unwrap_err();
            assert!(error.reason.contains("isn't connected"));
            let error = remote_shell_write(dir.into(), id.into(), "é".repeat(MAX_INPUT / 2 + 1)).await.unwrap_err();
            assert_eq!(error.status, Status::InvalidArg);

            remote_shell_close(dir.into(), id.into()).await.unwrap();
            assert_eq!(response(remote_shell_state(dir.into()).await)["shells"], json!([]));
            assert!(remote_shell_read(dir.into(), id.into(), 0).await.unwrap_err().reason.contains("closed"));
            let error = remote_shell_answer_host_key(dir.into(), "1".into(), true).await.unwrap_err();
            assert!(error.reason.contains("no longer waiting"));

            // A late reconnect must not initialize the SSH service after teardown.
            crate::shutdown(dir.into()).await.unwrap();
            let error = remote_shell_open(dir.into(), "build".into()).await.unwrap_err();
            assert!(error.reason.contains("shut down"));
        }).await;
    }

    #[test]
    fn scrollback_is_bounded_and_reports_dropped_output() {
        let mut output = Output::new();
        output.push(b"hello ");
        let (text, cursor, truncated) = output.read(0);
        assert_eq!((text.as_str(), cursor, truncated), ("hello ", 6, false));
        output.push(&vec![b'x'; SCROLLBACK]);
        assert_eq!(output.bytes.len(), SCROLLBACK);
        // A reader that already consumed the dropped bytes has missed nothing.
        let (text, _, truncated) = output.read(6);
        assert!(!truncated);
        assert_eq!(text.len(), SCROLLBACK);
        // A reader still behind the dropped prefix is told so.
        let (text, cursor, truncated) = output.read(0);
        assert!(truncated);
        assert_eq!(text.len(), SCROLLBACK);
        assert_eq!(cursor, output.end());
        let (text, _, truncated) = output.read(cursor);
        assert!(text.is_empty() && !truncated);
    }

    #[test]
    fn reads_stop_before_a_split_character() {
        let mut output = Output::new();
        let snowman = "☃".as_bytes();
        output.push(&[b'a', snowman[0], snowman[1]]);
        let (text, cursor, _) = output.read(0);
        assert_eq!((text.as_str(), cursor), ("a", 1));
        output.push(&snowman[2..]);
        let (text, cursor, _) = output.read(cursor);
        assert_eq!((text.as_str(), cursor), ("☃", 4));
    }

    #[test]
    fn shell_ids_are_positive_integers() {
        assert_eq!(parse_id("3").unwrap(), 3);
        for bad in ["0", "-1", "", "1/../2", "x"] { assert!(parse_id(bad).is_err(), "{bad}"); }
    }
}
