use omgui_engine::LaunchGuard;
use omgui_rpc::rpc::RpcError;
use async_trait::async_trait;
use omgui_util_api::error::{Errc, Result, fail};
use omgui_time::format_iso_ms;
use omgui_util_api::time::{now_ms, now_secs};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

pub const STATE_FOLDER: &str = "agy-rate";
pub const DIR_VAR: &str = "AGY_RATE_DIR";
pub const MIN_GAP: Duration = Duration::from_secs(10);
pub const COOLDOWN: Duration = Duration::from_secs(900);
pub const STOP: &str = "STOP";
pub const COOLDOWN_FILE: &str = "cooldown";
pub const RUNS_LOG: &str = "runs.log";
pub const LOCK: &str = "lock";
const TOKEN: &str = "token";
const LOCK_STALE: Duration = Duration::from_secs(60);
const LOCK_POLL: Duration = Duration::from_millis(50);

pub fn default_dir() -> PathBuf {
    let configured = std::env::var(DIR_VAR).ok();
    let override_dir = configured.as_deref().filter(|dir| absolute_text(dir)).map(PathBuf::from);
    if configured.is_some() && override_dir.is_none() {
        tracing::warn!(
            dir = configured.as_deref().unwrap_or_default(),
            "AGY_RATE_DIR must be an absolute path (/..., C:/..., C:\\..., //server/...); using the default Antigravity state folder"
        );
    }
    resolve_dir(override_dir, omgui_exec::paths::home())
}

fn absolute_text(text: &str) -> bool {
    let bytes = text.as_bytes();
    text.starts_with('/')
        || text.starts_with('\\')
        || (bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'/' | b'\\'))
}

fn absolute_dir(path: &Path) -> bool {
    path.to_str().is_some_and(absolute_text)
}

fn resolve_dir(override_dir: Option<PathBuf>, home: Option<PathBuf>) -> PathBuf {
    override_dir
        .filter(|dir| absolute_dir(dir))
        .or_else(|| home.map(|home| home.join(".omp").join(STATE_FOLDER)))
        .unwrap_or_default()
}

fn unique(prefix: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!("{prefix}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

pub struct RateGuard {
    dir: PathBuf,
    min_gap: Duration,
    cooldown: Duration,
    started: AtomicBool,
    handled_startup: AtomicBool,
}

impl RateGuard {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), min_gap: MIN_GAP, cooldown: COOLDOWN, started: AtomicBool::new(false), handled_startup: AtomicBool::new(false) }
    }

    pub fn with_timing(dir: impl Into<PathBuf>, min_gap: Duration, cooldown: Duration) -> Self {
        Self { dir: dir.into(), min_gap, cooldown, started: AtomicBool::new(false), handled_startup: AtomicBool::new(false) }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    async fn enter(&self) -> Result<()> {
        std::fs::create_dir_all(&self.dir).map_err(|err| omgui_util_api::error::err(Errc::Io, format!("{}: {err}", self.dir.display())))?;
        let gap_ms = i64::try_from(self.min_gap.as_millis()).unwrap_or(i64::MAX);
        loop {
            let lock = self.acquire().await?;
            if self.path(STOP).exists() {
                return fail(
                    Errc::Rejected,
                    format!("Antigravity is stopped after a possible account problem; check your Antigravity account, then delete {}", self.path(STOP).display()),
                );
            }
            let now = now_ms();
            if let Some(until) = self.cooldown_until() {
                let until_ms = i64::try_from(until.saturating_mul(1000)).unwrap_or(i64::MAX);
                if until_ms > now {
                    return fail(
                        Errc::Busy,
                        format!("Antigravity is paused after repeated rate limiting; try again after {}", format_iso_ms(until_ms)),
                    );
                }
            }
            let wait = self.last_start_ms().map_or(0, |last| gap_ms.saturating_sub(now.saturating_sub(last)).max(0));
            if wait > 0 {
                drop(lock);
                tokio::time::sleep(Duration::from_millis(wait as u64)).await;
                continue;
            }
            self.append_start(now_secs())?;
            return Ok(());
        }
    }

    async fn acquire(&self) -> Result<DirLock> {
        let path = self.path(LOCK);
        let token = unique("omgui");
        loop {
            match std::fs::create_dir(&path) {
                Ok(()) => {
                    if let Err(err) = std::fs::write(path.join(TOKEN), format!("{token}\n")) {
                        let _ = std::fs::remove_dir(&path);
                        return Err(omgui_util_api::error::err(Errc::Io, format!("{}: {err}", path.join(TOKEN).display())));
                    }
                    return Ok(DirLock { path, token });
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(omgui_util_api::error::err(Errc::Io, format!("{}: {err}", path.display()))),
            }
            if stale(&path) {
                let stale_path = self.dir.join(format!("{LOCK}.stale.{}", unique("omgui")));
                if std::fs::rename(&path, &stale_path).is_ok() {
                    let _ = std::fs::remove_dir_all(&stale_path);
                }
                continue;
            }
            tokio::time::sleep(LOCK_POLL).await;
        }
    }

    fn cooldown_until(&self) -> Option<u64> {
        std::fs::read_to_string(self.path(COOLDOWN_FILE)).ok()?.trim().parse().ok()
    }

    fn last_start_ms(&self) -> Option<i64> {
        let path = self.path(RUNS_LOG);
        let secs: i64 = std::fs::read_to_string(&path).ok()?.lines().rev().find_map(|line| line.split_whitespace().next()?.parse().ok())?;
        let secs_ms = secs.checked_mul(1000)?;
        let written = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|age| i64::try_from(age.as_millis()).ok());
        Some(written.filter(|ms| *ms >= secs_ms).unwrap_or_else(|| secs_ms.saturating_add(1000)))
    }

    fn append_start(&self, now: u64) -> Result<()> {
        let path = self.path(RUNS_LOG);
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|err| omgui_util_api::error::err(Errc::Io, format!("{}: {err}", path.display())))?;
        writeln!(file, "{now} omgui").map_err(|err| omgui_util_api::error::err(Errc::Io, format!("{}: {err}", path.display())))
    }

    fn observe(&self, text: &str) {
        if account_problem(text) {
            self.stop();
        } else if rate_limited(text) {
            self.pause();
        }
    }

    fn write_marker(&self, name: &str, value: &str) -> io::Result<()> {
        let target = self.path(name);
        let temp = self.dir.join(format!("{name}.{}.tmp", unique("omgui")));
        std::fs::write(&temp, value)?;
        if let Err(err) = std::fs::rename(&temp, &target) {
            let _ = std::fs::remove_file(&temp);
            return Err(err);
        }
        Ok(())
    }

    fn stop(&self) {
        if let Err(err) = self.write_marker(STOP, &format_iso_ms(now_ms())) {
            tracing::warn!(%err, dir = %self.dir.display(), "couldn't write Antigravity's STOP marker");
        }
    }

    fn pause(&self) {
        let until = now_secs().saturating_add(self.cooldown.as_secs());
        if self.cooldown_until().is_none_or(|current| current < until)
            && let Err(err) = self.write_marker(COOLDOWN_FILE, &until.to_string()) {
                tracing::warn!(%err, dir = %self.dir.display(), "couldn't write Antigravity's cooldown");
            }
    }
}

struct DirLock {
    path: PathBuf,
    token: String,
}

impl Drop for DirLock {
    fn drop(&mut self) {
        let ours = std::fs::read_to_string(self.path.join(TOKEN)).is_ok_and(|found| found.trim() == self.token);
        if ours {
            let _ = std::fs::remove_file(self.path.join(TOKEN));
            let _ = std::fs::remove_dir(&self.path);
        }
    }
}

fn stale(path: &Path) -> bool {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .is_ok_and(|time| time.elapsed().is_ok_and(|age| age >= LOCK_STALE))
}

#[async_trait]
impl LaunchGuard for RateGuard {
    fn child(&self) -> Arc<dyn LaunchGuard> {
        Arc::new(Self {
            dir: self.dir.clone(),
            min_gap: self.min_gap,
            cooldown: self.cooldown,
            started: AtomicBool::new(false),
            handled_startup: AtomicBool::new(false),
        })
    }

    async fn before_launch(&self) -> Result<()> {
        self.enter().await
    }

    fn started(&self) {
        self.started.store(true, Ordering::Relaxed);
    }

    fn rpc_error(&self, error: &RpcError) {
        let RpcError::Command { message, code, data, .. } = error else { return };
        let texts = [message.as_str(), code.as_deref().unwrap_or(""), data.as_deref().unwrap_or("")];
        if texts.iter().any(|text| account_problem(text)) {
            self.stop();
        } else if code.as_deref().and_then(|code| code.parse::<i64>().ok()) == Some(429) || texts.iter().any(|text| rate_limited(text)) {
            self.pause();
        }
    }

    fn closed(&self, status: Option<ExitStatus>, stderr: &str) {
        if self.started.load(Ordering::Relaxed) || !status.is_some_and(|status| !status.success()) {
            return;
        }
        if self.handled_startup.swap(true, Ordering::Relaxed) {
            return;
        }
        self.observe(stderr);
    }
}

pub fn account_problem(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("terms of service")
        || lower.contains("suspended")
        || ["account locked", "account is locked", "account disabled", "account is disabled"].iter().any(|pattern| lower.contains(pattern))
}

pub fn rate_limited(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("resource_exhausted") || lower.contains("resource has been exhausted") || has_code_429(&lower)
}

fn has_code_429(lower: &str) -> bool {
    lower.match_indices("\"code\"").any(|(start, _)| {
        let rest = lower[start + 6..].trim_start();
        rest.strip_prefix(':').map(str::trim_start).is_some_and(|rest| {
            rest.strip_prefix("429").is_some_and(|rest| !rest.as_bytes().first().is_some_and(u8::is_ascii_digit))
        })
    })
}

#[cfg(test)]
#[path = "rate_tests.rs"]
mod tests;
