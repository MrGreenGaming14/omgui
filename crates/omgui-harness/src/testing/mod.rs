mod scripted;

pub use scripted::{ScriptedAdapter, Seen};

use crate::kit::NativeCodec;
use omgui_core::{Dom, Draft, MemorySink, NodeId, Patch, PatchSink, TextUpdate};
use omgui_util::error::Result;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::watch;

#[derive(Default)]
pub struct WatchSink {
    pub inner: MemorySink,
    pub seq: watch::Sender<u64>,
}

impl PatchSink for WatchSink {
    fn commit_at(&self, draft: Draft, ts: i64) -> Result<Patch> {
        let patch = self.inner.commit_at(draft, ts)?;
        self.seq.send_replace(patch.seq);
        Ok(patch)
    }

    fn reconcile_text_at(&self, node: NodeId, update: TextUpdate<'_>, ts: i64) -> Result<Option<u64>> {
        let seq = self.inner.reconcile_text_at(node, update, ts)?;
        if let Some(seq) = seq { self.seq.send_replace(seq); }
        Ok(seq)
    }
}

impl WatchSink {
    pub async fn until(&self, what: &str, done: impl Fn(&Dom) -> bool) {
        let mut seq = self.seq.subscribe();
        let wait = async {
            while !self.inner.with_dom(&done) {
                seq.changed().await.expect("the sender lives in self");
            }
        };
        if tokio::time::timeout(Duration::from_secs(20), wait).await.is_err() {
            panic!("timed out waiting for {what}:\n{}", self.inner.with_dom(omgui_core::xml::to_string));
        }
    }
}

pub fn round_trip<C: NativeCodec>(native: &Path) {
    let import = |path: &Path| {
        let sink = MemorySink::new();
        C::import(path, &sink).unwrap_or_else(|e| panic!("importing {}: {e}", path.display()));
        sink.dom()
    };
    let first = import(native);
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join(native.file_name().unwrap_or("session".as_ref()));
    C::export(&first, &out).unwrap_or_else(|e| panic!("exporting {}: {e}", native.display()));
    assert_eq!(omgui_core::xml::to_string(&import(&out)), omgui_core::xml::to_string(&first), "{}", native.display());
}

#[derive(Debug, Clone)]
pub struct FakeProcess {
    dir: PathBuf,
    executable: PathBuf,
}

impl FakeProcess {
    pub fn install(dir: &Path, script: &str) -> io::Result<Self> {
        let dir = std::path::absolute(dir)?;
        let executable = dir.join(format!("harness{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(dir.join("script"), script)?;
        std::fs::write(dir.join("version"), "19.0.0\n")?;
        let fixture = env!("OMGUI_FAKE_HARNESS");
        // Reinstalling replaces the transcript, not the executable (which can
        // still be held open on Windows). Never copy over one of our hardlinks.
        if !executable.is_file() {
            match std::fs::hard_link(fixture, &executable) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(_) => { std::fs::copy(fixture, &executable)?; }
            }
        }
        Ok(Self { dir, executable })
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub fn args(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("args")).map(|t| t.lines().map(str::to_owned).collect()).unwrap_or_default()
    }

    /// The environment the fake harness was last started with.
    pub fn env(&self) -> BTreeMap<String, String> {
        let text = std::fs::read_to_string(self.dir.join("env")).unwrap_or_default();
        text.lines().filter_map(|line| line.split_once('=').map(|(key, value)| (key.to_owned(), value.to_owned()))).collect()
    }

    pub fn received(&self) -> Vec<serde_json::Value> {
        self.received_on("stdin.log")
    }

    pub fn received_on_jam_lane(&self) -> Vec<serde_json::Value> {
        self.received_on("jam.log")
    }

    fn received_on(&self, log: &str) -> Vec<serde_json::Value> {
        let text = std::fs::read_to_string(self.dir.join(log)).unwrap_or_default();
        text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect()
    }
}

#[cfg(feature = "omp")]
pub fn handshake_v2() -> String {
    r#"> {"type":"ready","protocolVersion":1,"supportedProtocolVersions":[1,2],"maxFrameBytes":1048576,"maxReassembledFrameBytes":67108864,"supportsBashExcludeFromContext":true}
< negotiate_protocol neg
> {"type":"response","id":"{{neg}}","command":"negotiate_protocol","success":true,"data":{"protocolVersion":2}}
"#
    .to_owned()
}
