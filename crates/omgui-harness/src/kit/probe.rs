use omgui_contracts_harness::{Availability, AvailabilityStatus};
use std::collections::HashMap;
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use omgui_exec::exec;
use omgui_util_api::LockExt;
use tokio::sync::watch;

pub(crate) async fn probe(program: &Path, version_args: &[&str]) -> Availability {
    let Some(exe) = exec::which(program) else {
        return Availability::unavailable(AvailabilityStatus::NotInstalled, format!("`{}` not found", program.display()));
    };
    let key = ProbeKey { executable: exe.clone(), args: version_args.iter().map(|arg| (*arg).to_owned()).collect() };
    PROBES.run(key, probe_executable(exe, version_args)).await
}

async fn probe_executable(executable: PathBuf, version_args: &[&str]) -> Availability {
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

pub(crate) struct ProbeFlights<K, V> {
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
    pub(crate) async fn run(&self, key: K, probe: impl Future<Output = V>) -> V {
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
            if rx.changed().await.is_ok() && let Some(value) = rx.borrow().clone() {
                return value;
            }
        }
    }
}

#[cfg(test)]
mod tests;
