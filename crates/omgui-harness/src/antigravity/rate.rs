//! The account safeguards Antigravity's `agy-run` wrapper keeps in `~/.omp/agy-rate` (or `$AGY_RATE_DIR`),
//! applied to every session the app launches so both clients share one stop switch, one rate-limit cooldown
//! and one run log.
//!
//! The wrapper is the reference: `STOP` refuses every run, `cooldown` holds the Unix second to wait until,
//! and `runs.log` records one `<epoch> <role>` line per start so starts stay at least ten seconds apart.
//! Admission is serialized across processes with a `lock` directory, and only JSON-RPC error responses from
//! agy carry account and rate signals; a session's ordinary output and stderr never do.

use crate::kit::{LaunchGuard, RpcError};
use async_trait::async_trait;
use omgui_util::error::{Errc, Error, Result, fail};
use omgui_util::time::{format_iso_ms, now_ms, now_secs};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

/// The shared state folder under `~/.omp`, the same one the `agy-run` wrapper uses.
pub const STATE_FOLDER: &str = "agy-rate";
/// An absolute folder that overrides the default state folder in both the app and the wrapper.
pub const DIR_VAR: &str = "AGY_RATE_DIR";
/// Wrapper and app record one run start per ten seconds.
pub const MIN_GAP: Duration = Duration::from_secs(10);
/// Repeated rate limiting pauses both clients for fifteen minutes.
pub const COOLDOWN: Duration = Duration::from_secs(900);
/// Present after an account problem; the user deletes it once the account works again.
pub const STOP: &str = "STOP";
pub const COOLDOWN_FILE: &str = "cooldown";
pub const RUNS_LOG: &str = "runs.log";
/// Admission lock; created with an atomic `mkdir` and removed by the owner named in `lock/token`.
pub const LOCK: &str = "lock";
const TOKEN: &str = "token";
const LOCK_STALE: Duration = Duration::from_secs(60);
const LOCK_POLL: Duration = Duration::from_millis(50);

/// `$AGY_RATE_DIR` when absolute, else `~/.omp/agy-rate`, or an empty path when no home folder exists.
pub fn default_dir() -> PathBuf {
    let configured = std::env::var(DIR_VAR).ok();
    let override_dir = configured.as_deref().filter(|dir| absolute_text(dir)).map(PathBuf::from);
    if configured.is_some() && override_dir.is_none() {
        tracing::warn!(
            dir = configured.as_deref().unwrap_or_default(),
            "AGY_RATE_DIR must be an absolute path (/..., C:/..., C:\\..., //server/...); using the default Antigravity state folder"
        );
    }
    resolve_dir(override_dir, omgui_util::fs::home())
}

/// `/...`, `C:/...`, `C:\...` or `//server/...` (and the backslash UNC form), as both clients accept it.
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

/// A name that no concurrent launch, process or stale reclaim shares.
fn unique(prefix: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!("{prefix}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

/// Applies the wrapper's shared state to a launch and watches the child's JSON-RPC errors.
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

    /// A guard with shorter timing, for tests that would otherwise wait out the real ten-second spacing.
    pub fn with_timing(dir: impl Into<PathBuf>, min_gap: Duration, cooldown: Duration) -> Self {
        Self { dir: dir.into(), min_gap, cooldown, started: AtomicBool::new(false), handled_startup: AtomicBool::new(false) }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Admission: take the inter-process lock, recheck STOP and cooldown, wait out the gap without the lock,
    /// then log the start. A launch cancelled while waiting never appends.
    async fn enter(&self) -> Result<()> {
        std::fs::create_dir_all(&self.dir).map_err(|err| Error::new(Errc::Io, format!("{}: {err}", self.dir.display())))?;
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
                // Release the lock while sleeping, then retry from the top so STOP and cooldown are rechecked.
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
                        return Err(Error::new(Errc::Io, format!("{}: {err}", path.join(TOKEN).display())));
                    }
                    return Ok(DirLock { path, token });
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(Error::new(Errc::Io, format!("{}: {err}", path.display()))),
            }
            if stale(&path) {
                // Take the stale lock by renaming it first: only one reclaimer can win, and it removes its
                // own renamed copy. A failed rename means another client already won; retry from the top.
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

    /// When the last logged start happened, as precisely as `runs.log` allows. The line keeps whole epoch
    /// seconds for the wrapper; the file's mtime gives the sub-second part when it matches the line.
    fn last_start_ms(&self) -> Option<i64> {
        let path = self.path(RUNS_LOG);
        let secs: i64 = std::fs::read_to_string(&path).ok()?.lines().rev().find_map(|line| line.split_whitespace().next()?.parse().ok())?;
        let secs_ms = secs.checked_mul(1000)?;
        let written = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|age| i64::try_from(age.as_millis()).ok());
        // No precise time, or one older than the line: round up to the end of the logged second, so the
        // next start is never short of the full gap.
        Some(written.filter(|ms| *ms >= secs_ms).unwrap_or_else(|| secs_ms.saturating_add(1000)))
    }

    fn append_start(&self, now: u64) -> Result<()> {
        let path = self.path(RUNS_LOG);
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|err| Error::new(Errc::Io, format!("{}: {err}", path.display())))?;
        writeln!(file, "{now} omgui").map_err(|err| Error::new(Errc::Io, format!("{}: {err}", path.display())))
    }

    /// Account problems win over rate limiting, as in the wrapper; both writes are temp-then-rename.
    fn observe(&self, text: &str) {
        if account_problem(text) {
            self.stop();
        } else if rate_limited(text) {
            self.pause();
        }
    }

    /// Write a marker beside its target and rename it into place; `std::fs::rename` replaces an existing
    /// file on Windows and Unix, so readers never see a truncated STOP or cooldown.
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
        if self.cooldown_until().is_none_or(|current| current < until) {
            if let Err(err) = self.write_marker(COOLDOWN_FILE, &until.to_string()) {
                tracing::warn!(%err, dir = %self.dir.display(), "couldn't write Antigravity's cooldown");
            }
        }
    }
}

/// A held admission lock. Dropping it removes the directory only when it still carries our token, which
/// also covers a launch future cancelled while it holds the lock.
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

    /// Only a JSON-RPC error response, with its code/message/data, may write STOP or cooldown. Ordinary
    /// stderr and agent output are never scanned here.
    fn rpc_error(&self, error: &RpcError) {
        let RpcError::Command { message, code, data, .. } = error else { return };
        let texts = [message.as_str(), code.as_deref().unwrap_or(""), data.as_deref().unwrap_or("")];
        if texts.iter().any(|text| account_problem(text)) {
            self.stop();
        } else if code.as_deref().and_then(|code| code.parse::<i64>().ok()) == Some(429) || texts.iter().any(|text| rate_limited(text)) {
            self.pause();
        }
    }

    /// A failed exit before setup finished is the only stderr that counts, and it is read once so a STOP the
    /// user deleted during a running session stays deleted.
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

/// `terms of service`, `suspended`, or an `account` that `is` locked/disabled, ignoring case.
pub fn account_problem(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("terms of service")
        || lower.contains("suspended")
        || ["account locked", "account is locked", "account disabled", "account is disabled"].iter().any(|pattern| lower.contains(pattern))
}

/// `RESOURCE_EXHAUSTED`, `resource has been exhausted`, or a JSON `"code"` of 429, ignoring case.
pub fn rate_limited(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("resource_exhausted") || lower.contains("resource has been exhausted") || has_code_429(&lower)
}

/// Whether the text has `"code"`, optional spaces, `:`, optional spaces and `429`, as JSON error codes do.
fn has_code_429(lower: &str) -> bool {
    lower.match_indices("\"code\"").any(|(start, _)| {
        let rest = lower[start + 6..].trim_start();
        rest.strip_prefix(':').map(str::trim_start).is_some_and(|rest| {
            rest.strip_prefix("429").is_some_and(|rest| !rest.as_bytes().first().is_some_and(u8::is_ascii_digit))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_and_rate_triggers_match_the_wrapper() {
        for text in ["Terms of Service changed", "your account was suspended", "account is locked", "your account disabled", "Account is Disabled"] {
            assert!(account_problem(text), "{text}");
        }
        for text in ["no problem here", "the account is fine", "account enabled", "self-suspending"] {
            assert!(!account_problem(text), "{text}");
        }
        for text in [r#"{"error":{"code":429,"message":"quota"}}"#, r#""code": 429"#, "RESOURCE_EXHAUSTED", "resource has been exhausted"] {
            assert!(rate_limited(text), "{text}");
        }
        for text in [r#""code": 430"#, r#""code": 1429"#, "code 429"] {
            assert!(!rate_limited(text), "{text}");
        }
    }

    #[test]
    fn the_state_folder_is_an_absolute_env_override_or_the_omp_home() {
        let home = std::env::temp_dir().join("omp-home");
        let shared = std::env::temp_dir().join("shared-agy");
        assert_eq!(resolve_dir(None, Some(home.clone())), home.join(".omp").join(STATE_FOLDER));
        assert_eq!(resolve_dir(Some(shared.clone()), Some(home.clone())), shared);
        assert_eq!(resolve_dir(Some(PathBuf::from("relative/agy")), Some(home.clone())), home.join(".omp").join(STATE_FOLDER));
        assert_eq!(resolve_dir(None, None), PathBuf::new());
        for valid in ["/var/agy", "//server/share/agy", "C:/agy", "C:\\agy"] {
            assert!(absolute_text(valid), "{valid}");
        }
        for invalid in ["", "relative/agy", "C:agy", "agy"] {
            assert!(!absolute_text(invalid), "{invalid}");
        }
    }

    #[test]
    fn a_marker_write_replaces_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let guard = RateGuard::new(dir.path());
        guard.write_marker(COOLDOWN_FILE, "1").unwrap();
        guard.write_marker(COOLDOWN_FILE, "2").unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join(COOLDOWN_FILE)).unwrap(), "2");
        assert!(std::fs::read_dir(dir.path()).unwrap().all(|entry| !entry.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
    }
}
