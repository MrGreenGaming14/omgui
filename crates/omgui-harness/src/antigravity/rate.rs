//! The account safeguards Antigravity's `agy-run` wrapper keeps in `~/.omp/agy-rate`, applied to every session
//! the app launches so both clients share one stop switch, one rate-limit cooldown and one run log.
//!
//! The wrapper is the reference: `STOP` refuses every run, `cooldown` holds the Unix second to wait until, and
//! `runs.log` records one `<epoch> <role>` line per start so starts stay at least ten seconds apart.

use crate::kit::{LaunchGuard, RpcError};
use async_trait::async_trait;
use omgui_util::error::{Errc, Error, Result, fail};
use omgui_util::time::{format_iso_ms, now_ms, now_secs};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The shared state folder under `~/.omp`, the same one the `agy-run` wrapper uses.
pub const STATE_FOLDER: &str = "agy-rate";
/// Wrapper and app record one run start per ten seconds.
pub const MIN_GAP: Duration = Duration::from_secs(10);
/// Repeated rate limiting pauses both clients for fifteen minutes.
pub const COOLDOWN: Duration = Duration::from_secs(900);
/// Present after an account problem; the user deletes it once the account works again.
pub const STOP: &str = "STOP";
pub const COOLDOWN_FILE: &str = "cooldown";
pub const RUNS_LOG: &str = "runs.log";

/// `~/.omp/agy-rate`, or an empty path when no home folder can be resolved.
pub fn default_dir() -> PathBuf {
    omgui_util::fs::home().map_or_else(PathBuf::new, |home| home.join(".omp").join(STATE_FOLDER))
}

/// Applies the wrapper's shared state to a launch and watches the child for the same account and rate signals.
pub struct RateGuard {
    dir: PathBuf,
    min_gap: Duration,
    cooldown: Duration,
}

impl RateGuard {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), min_gap: MIN_GAP, cooldown: COOLDOWN }
    }

    /// A guard with shorter timing, for tests that would otherwise wait out the real ten-second spacing.
    pub fn with_timing(dir: impl Into<PathBuf>, min_gap: Duration, cooldown: Duration) -> Self {
        Self { dir: dir.into(), min_gap, cooldown }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Refuse a stopped or cooling-down account, then wait out the spacing and record the start.
    async fn enter(&self) -> Result<()> {
        // One launch at a time in this process: two sessions would otherwise read the same last line and
        // both start together. The wrapper and other app instances remain concurrent best-effort peers.
        static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _slot = SERIAL.lock().await;
        std::fs::create_dir_all(&self.dir).map_err(|err| Error::new(Errc::Io, format!("{}: {err}", self.dir.display())))?;
        if self.path(STOP).exists() {
            return fail(
                Errc::Rejected,
                format!("Antigravity is stopped after a possible account problem; check your Antigravity account, then delete {}", self.path(STOP).display()),
            );
        }
        let now = now_secs();
        if let Some(until) = self.cooldown_until().filter(|until| *until > now) {
            return fail(
                Errc::Busy,
                format!("Antigravity is paused after repeated rate limiting; try again after {}", format_iso_ms(i64::try_from(until).unwrap_or(i64::MAX) * 1000)),
            );
        }
        let gap = self.min_gap.as_secs().max(1) as i64;
        if let Some(last) = self.last_start() {
            let wait = gap.saturating_sub(now_secs() as i64 - last).clamp(0, gap);
            if wait > 0 {
                tokio::time::sleep(Duration::from_secs(wait as u64)).await;
            }
        }
        self.append_start(now_secs())
    }

    fn cooldown_until(&self) -> Option<u64> {
        std::fs::read_to_string(self.path(COOLDOWN_FILE)).ok()?.trim().parse().ok()
    }

    /// The epoch second of the latest logged start, if the log has a usable line.
    fn last_start(&self) -> Option<i64> {
        let text = std::fs::read_to_string(self.path(RUNS_LOG)).ok()?;
        text.lines().rev().find_map(|line| line.split_whitespace().next()?.parse().ok())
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

    /// Account problems win over rate limiting, as in the wrapper; both writes tolerate a later existing value.
    fn observe(&self, text: &str) {
        if account_problem(text) {
            self.stop();
        } else if rate_limited(text) {
            self.pause();
        }
    }

    fn stop(&self) {
        let _ = omgui_util::fs::write_atomic(&self.path(STOP), format_iso_ms(now_ms()).as_bytes(), None);
    }

    fn pause(&self) {
        let until = now_secs().saturating_add(self.cooldown.as_secs());
        if self.cooldown_until().is_none_or(|current| current < until) {
            let _ = omgui_util::fs::write_atomic(&self.path(COOLDOWN_FILE), until.to_string().as_bytes(), None);
        }
    }
}

#[async_trait]
impl LaunchGuard for RateGuard {
    async fn before_launch(&self) -> Result<()> {
        self.enter().await
    }

    fn rpc_error(&self, error: &RpcError) {
        self.observe(&error.to_string());
        if let Some(code) = error.code() {
            self.observe(code);
        }
        if let RpcError::Command { message, .. } = error {
            self.observe(message);
        }
    }

    fn stderr_line(&self, line: &str) {
        self.observe(line);
    }

    fn closed(&self, stderr: &str) {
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
}
