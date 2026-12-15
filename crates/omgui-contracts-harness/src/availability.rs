use std::collections::HashMap;
use std::future::Future;
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;
use omgui_util::LockExt;
use tokio::sync::watch;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AvailabilityStatus {
    Ready,
    NotInstalled,
    Unreachable,
    Incompatible,
    Failed,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Availability {
    pub status: AvailabilityStatus,
    pub detail: Option<String>,
    pub executable: Option<PathBuf>,
    pub version: Option<String>,
}

impl Availability {
    pub const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

    pub fn ready(executable: Option<PathBuf>, version: Option<String>) -> Self {
        Self { status: AvailabilityStatus::Ready, detail: version.clone(), executable, version }
    }

    pub fn unavailable(status: AvailabilityStatus, reason: impl Into<String>) -> Self {
        Self { status, detail: Some(reason.into()), executable: None, version: None }
    }

    pub fn is_ready(&self) -> bool { self.status == AvailabilityStatus::Ready }

    pub async fn probe(program: &Path, version_args: &[&str]) -> Self {
        use omgui_util::exec;
        let Some(exe) = exec::which(program) else {
            return Self::unavailable(AvailabilityStatus::NotInstalled, format!("`{}` not found", program.display()));
        };
        let key = ProbeKey { executable: exe.clone(), args: version_args.iter().map(|arg| (*arg).to_owned()).collect() };
        PROBES.run(key, probe_executable(exe, version_args)).await
    }
}

async fn probe_executable(executable: PathBuf, version_args: &[&str]) -> Availability {
    use omgui_util::exec;
    match exec::probe_cli(&executable, version_args, Availability::PROBE_TIMEOUT).await {
        Ok(stdout) => Availability::ready(Some(executable), exec::parse_version(&stdout)),
        Err(err) => Availability { executable: Some(executable), ..Availability::unavailable(AvailabilityStatus::Failed, err.to_string()) },
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ProbeKey {
    executable: PathBuf,
    args: Vec<String>,
}

static PROBES: LazyLock<ProbeFlights<ProbeKey, Availability>> = LazyLock::new(ProbeFlights::default);

/// Coalesce concurrent work by key without caching completed results. The leader removes its key
/// on completion or cancellation before its sender drops, so followers retry after cancellation.
pub struct ProbeFlights<K, V> {
    entries: Mutex<HashMap<K, watch::Receiver<Option<V>>>>,
}

impl<K, V> Default for ProbeFlights<K, V> {
    fn default() -> Self { Self { entries: Mutex::new(HashMap::new()) } }
}

struct LeaderGuard<'a, K: Eq + Hash, V> {
    entries: &'a Mutex<HashMap<K, watch::Receiver<Option<V>>>>,
    key: K,
    tx: watch::Sender<Option<V>>,
}

impl<K: Eq + Hash, V> Drop for LeaderGuard<'_, K, V> {
    fn drop(&mut self) {
        self.entries.locked().remove(&self.key);
    }
}

impl<K: Clone + Eq + Hash, V: Clone + Send + Sync> ProbeFlights<K, V> {
    pub async fn run(&self, key: K, probe: impl Future<Output = V>) -> V {
        loop {
            let (mut rx, leader) = {
                let mut entries = self.entries.locked();
                if let Some(rx) = entries.get(&key) {
                    (rx.clone(), None)
                } else {
                    let (tx, rx) = watch::channel(None);
                    entries.insert(key.clone(), rx.clone());
                    (rx, Some(tx))
                }
            };
            if let Some(tx) = leader {
                let guard = LeaderGuard { entries: &self.entries, key, tx };
                let value = probe.await;
                guard.tx.send_replace(Some(value.clone()));
                return value;
            }
            // Only the leader publishes, exactly once. A closed channel without
            // a value means it was cancelled; compete to take its place.
            if rx.changed().await.is_ok() && let Some(value) = rx.borrow().clone() {
                return value;
            }
        }
    }
}

#[cfg(test)]
mod tests;
