//! Test helpers: a scripted stand-in process, a sink that can be awaited, the native round-trip check, and
//! a scripted harness for app tests.

mod scripted;

pub use scripted::{FORM, ScriptedAdapter, Seen};

use crate::kit::NativeCodec;
use loa_core::{Dom, Draft, MemorySink, Patch, PatchSink};
use loa_util::error::Result;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::watch;

/// A [`MemorySink`] that announces every commit's seq.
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
}

impl WatchSink {
    /// Waits until `done` holds for the DOM; panics after 20 seconds.
    pub async fn until(&self, what: &str, done: impl Fn(&Dom) -> bool) {
        let mut seq = self.seq.subscribe();
        let wait = async {
            while !self.inner.with_dom(&done) {
                seq.changed().await.expect("the sender lives in self");
            }
        };
        if tokio::time::timeout(Duration::from_secs(20), wait).await.is_err() {
            panic!("timed out waiting for {what}:\n{}", self.inner.with_dom(loa_core::xml::to_string));
        }
    }
}

/// Imports `native`, exports it and imports the export again; both DOMs must be equal.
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
    assert_eq!(loa_core::xml::to_string(&import(&out)), loa_core::xml::to_string(&first), "{}", native.display());
}

const SCRIPT: &str = r#"#!/usr/bin/env bash
dir='@DIR@'
if [[ "$1" == "--version" ]]; then cat "$dir/version"; exit 0; fi
printf '%s\n' "$@" > "$dir/args"
: > "$dir/stdin.log"
declare -A ids
exec 3< "$dir/script"
while IFS= read -r step <&3 || [[ -n "$step" ]]; do
  # Transcript fixtures may have CRLF when checked out on Windows.
  step="${step%$'\r'}"
  case "$step" in
    '' | '#'*) ;;
    '> '*)
      out="${step:2}"
      for k in "${!ids[@]}"; do out="${out//"{{$k}}"/${ids[$k]}}"; done
      printf '%s\n' "$out" ;;
    '< '*)
      spec="${step:2}"; want="${spec%% *}"; name=""
      if [[ "$spec" == *' '* ]]; then name="${spec#* }"; fi
      if ! IFS= read -r line; then exit 0; fi
      printf '%s\n' "$line" >> "$dir/stdin.log"
      if [[ "$line" != *"\"type\":\"$want\""* && "$line" != *"\"method\":\"$want\""* ]]; then
        echo "fake harness: expected $want, got $line" >&2; exit 3
      fi
      if [[ -n "$name" && "$line" =~ \"id\":\"?([^\",}]*) ]]; then ids[$name]="${BASH_REMATCH[1]}"; fi ;;
    'stderr '*) echo "${step:7}" >&2 ;;
    'exit '*) exit "${step:5}" ;;
  esac
done
while IFS= read -r line; do printf '%s\n' "$line" >> "$dir/stdin.log"; done
exit 0
"#;

/// A scripted stand-in for a harness executable speaking line-delimited JSON on stdio. Script lines:
/// - `> {json}`: write the frame to stdout; `{{name}}` is replaced by an id captured earlier.
/// - `< kind [name]`: read one stdin frame, exit 3 unless its `type` or `method` is `kind`; capture its `id` as `name`.
/// - `stderr text`, `exit code`; `# …` and blank lines are ignored.
///
/// After the last line it reads stdin until EOF and exits 0, recording its arguments and every stdin frame.
#[derive(Debug, Clone)]
pub struct FakeProcess {
    dir: PathBuf,
    executable: PathBuf,
}

impl FakeProcess {
    /// Writes the fake into `dir` (which must exist) with `script` as its transcript.
    pub fn install(dir: &Path, script: &str) -> io::Result<Self> {
        let executable = dir.join("harness");
        std::fs::write(dir.join("script"), script)?;
        std::fs::write(dir.join("version"), "19.0.0\n")?;
        // Forward slashes: Git Bash on Windows reads them; other platforms are unaffected.
        loa_util::exec::write_executable(&executable, SCRIPT.replace("@DIR@", &dir.display().to_string().replace('\\', "/")))?;
        // On Windows, the `.cmd` launcher written beside the script.
        let executable = loa_util::exec::resolve(&executable);
        Ok(Self { dir: dir.to_path_buf(), executable })
    }

    /// Sets what `--version` prints.
    pub fn set_version(&self, version: &str) -> io::Result<()> {
        std::fs::write(self.dir.join("version"), format!("{version}\n"))
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    /// The arguments of the last run.
    pub fn args(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("args")).map(|t| t.lines().map(str::to_owned).collect()).unwrap_or_default()
    }

    /// Every frame the last run read from stdin, parsed.
    pub fn received(&self) -> Vec<serde_json::Value> {
        let text = std::fs::read_to_string(self.dir.join("stdin.log")).unwrap_or_default();
        text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect()
    }
}

/// The ready frame of omp 19 (protocol v1 and v2).
#[cfg(feature = "omp")]
pub const READY_V2: &str = r#"{"type":"ready","protocolVersion":1,"supportedProtocolVersions":[1,2],"maxFrameBytes":1048576,"maxReassembledFrameBytes":67108864,"supportsBashExcludeFromContext":true}"#;

/// Script lines for omp's startup with v2 negotiation, as the client performs it.
#[cfg(feature = "omp")]
pub fn handshake_v2() -> String {
    format!(
        "> {READY_V2}\n< negotiate_protocol neg\n> {{\"type\":\"response\",\"id\":\"{{{{neg}}}}\",\"command\":\"negotiate_protocol\",\"success\":true,\"data\":{{\"protocolVersion\":2}}}}\n"
    )
}
