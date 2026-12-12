use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_harness::{antigravity, omp::{HARNESS, account::{OmpLaunch, OmpService}}, registry::{self, HARNESSES}};
use omgui_models::{service::subscription_accounts, usage as quota};
use omgui_settings::app::{Config, ConfigStore, ProfileStore};
use omgui_util::error::Errc;
use serde::Serialize;

use crate::runtime::{Lease, blocking};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UsageReport {
    generated_at: Option<i64>,
    show_summary: bool,
    providers: Vec<Provider>,
    report_error: Option<String>,
}

#[derive(Serialize)]
struct Provider {
    id: String,
    name: String,
    accounts: Vec<Account>,
    capacity: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Account {
    label: String,
    status: &'static str,
    limits: Vec<Limit>,
    saved_resets: u64,
    usable_resets: u64,
    reset_target: Option<String>,
    reset_unavailable: Option<&'static str>,
    reset_expires_at: Option<i64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Limit {
    label: String,
    window: String,
    fraction: Option<f32>,
    resets_at: Option<i64>,
    reported_at: Option<i64>,
}

fn config(data: &Path) -> Result<Config> {
    ConfigStore::in_dir(data).load().map_err(|_| Error::from_reason("Could not read the workspace configuration."))
}

fn show_summary(data: &Path, config: &Config) -> Result<bool> {
    match ProfileStore::new(data.join("profiles")).load(&config.profile) {
        Ok(profile) => Ok(profile.show_usage_summary),
        Err(error) if error.code == Errc::NotFound => Ok(true),
        Err(_) => Err(Error::from_reason("Could not read the active profile.")),
    }
}

fn program(config: &Config) -> PathBuf {
    config.harness.executables.get(HARNESS).cloned().unwrap_or_else(|| PathBuf::from(HARNESS))
}

fn antigravity_program(config: &Config) -> PathBuf {
    config.harness.executables.get(antigravity::HARNESS).cloned()
        .unwrap_or_else(|| PathBuf::from(antigravity::EXECUTABLE))
}

/// One `agy usage` read serves both report modes for a short while: the sidebar (history) and
/// Details (live) refresh together, and agy keeps no history of its own. Holding the lock across
/// the read makes concurrent requests share it.
type AgyRead = (Instant, PathBuf, std::result::Result<Vec<antigravity::usage::QuotaLimit>, String>);
static AGY_QUOTA: LazyLock<tokio::sync::Mutex<Option<AgyRead>>> = LazyLock::new(Default::default);
const AGY_QUOTA_TTL: Duration = Duration::from_secs(30);

async fn antigravity_quota(path: PathBuf) -> std::result::Result<Vec<antigravity::usage::QuotaLimit>, String> {
    let mut cached = AGY_QUOTA.lock().await;
    if let Some((at, cached_path, result)) = cached.as_ref()
        && *cached_path == path && at.elapsed() < AGY_QUOTA_TTL
    {
        return result.clone();
    }
    let result = antigravity::usage::fetch_live(&path).await;
    *cached = Some((Instant::now(), path, result.clone()));
    result
}

const ANTIGRAVITY_PROVIDERS: &[&str] = &["google-antigravity", antigravity::HARNESS, "native:antigravity"];

fn merge_limits(existing: &mut Vec<quota::Limit>, incoming: Vec<quota::Limit>) {
    for limit in incoming {
        if let Some(slot) = existing.iter_mut().find(|item| item.window == limit.window && item.label == limit.label) {
            *slot = limit;
        } else {
            existing.push(limit);
        }
    }
}

fn merge_antigravity(usage: &mut quota::Usage, agy: Vec<antigravity::usage::QuotaLimit>, reported_at: i64) {
    if agy.is_empty() {
        return;
    }
    let limits: Vec<quota::Limit> = agy.into_iter().map(|limit| quota::Limit {
        label: limit.label,
        window: limit.window.to_owned(),
        fraction: Some(limit.fraction),
        resets_at: limit.resets_at,
        reported_at: Some(reported_at),
    }).collect();
    if usage.report_error.is_none() && usage.generated_at <= 0 {
        usage.generated_at = reported_at;
    }
    let provider_index = ANTIGRAVITY_PROVIDERS.iter()
        .find_map(|id| usage.providers.iter().position(|provider| provider.id == *id));
    let Some(provider_index) = provider_index else {
        let name = registry::find(antigravity::HARNESS).map_or("Antigravity", |h| h.label).to_owned();
        usage.providers.push(quota::Provider {
            id: antigravity::HARNESS.to_owned(),
            name,
            accounts: vec![quota::Account::new(quota::AccountSource::SignedIn, limits)],
            capacity: None,
        });
        return;
    };
    let accounts = &mut usage.providers[provider_index].accounts;
    if accounts.len() == 1 {
        merge_limits(&mut accounts[0].limits, limits);
    } else {
        accounts.push(quota::Account::new(quota::AccountSource::SignedIn, limits));
    }
}

const RESET_REPORT_TTL_MS: i64 = 300_000;

fn export(usage: quota::Usage, show_summary: bool) -> Result<String> {
    use quota::AccountSource::*;
    let now = omgui_util::time::now_ms();
    let report_failed = usage.report_error.is_some();
    let providers = usage.providers.into_iter().map(|provider| Provider {
        id: provider.id,
        name: provider.name,
        capacity: provider.capacity,
        accounts: provider.accounts.into_iter().map(|account| {
            let expires = account.reset_reported_at.and_then(|at| at.checked_add(RESET_REPORT_TTL_MS))
                .filter(|&at| !report_failed && at > now && at <= now + RESET_REPORT_TTL_MS + 60_000);
            let target = account.reset_target.filter(|t| quota::ResetTarget::parse(t.as_str()).is_some());
            let reset_unavailable = if account.resets.1 == 0 {
                None
            } else if expires.is_none() {
                Some("refresh-required")
            } else if target.is_none() {
                Some("invalid-credential")
            } else {
                None
            };
            let available = account.resets.1 > 0 && expires.is_some() && target.is_some();
            Account {
                label: account.label,
                status: match account.source {
                    Report => "report",
                    SignedIn => "signed-in",
                    UnlinkedReport => "unlinked-report",
                    UnlinkedSignIn => "unlinked-sign-in",
                },
                saved_resets: account.resets.0,
                usable_resets: account.resets.1,
                // This target stays in the native-to-host call. The renderer gets a disposable ticket.
                reset_target: target.filter(|_| available).map(|target| target.as_str().to_owned()),
                reset_unavailable,
                reset_expires_at: expires.filter(|_| available),
                limits: account.limits.into_iter().map(|limit| Limit {
                    label: limit.label,
                    window: limit.window,
                    fraction: limit.fraction,
                    resets_at: limit.resets_at,
                    reported_at: limit.reported_at,
                }).collect(),
            }
        }).collect(),
    }).collect();
    serde_json::to_string(&UsageReport {
        generated_at: Some(usage.generated_at).filter(|&at| at > 0),
        show_summary,
        providers,
        report_error: usage.report_error,
    }).map_err(|_| Error::from_reason("Could not encode the usage report."))
}

#[napi]
pub(crate) async fn usage_report(data_dir: String, mode: String) -> Result<String> {
    let live = match mode.as_str() {
        "live" => true,
        "history" => false,
        _ => return Err(Error::new(Status::InvalidArg, "Invalid usage mode")),
    };
    let lease = Lease::acquire(data_dir).await?;
    let dir = lease.data_dir().to_owned();
    let (config, show_summary) = blocking(move || {
        let config = config(&dir)?;
        let show_summary = show_summary(&dir, &config)?;
        Ok((config, show_summary))
    }).await?;
    let path = program(&config);
    let read = |result: std::result::Result<quota::Usage, String>| result.unwrap_or_else(|error| quota::Usage {
        report_error: Some(error), ..quota::Usage::default()
    });
    // agy keeps no usage history, so both modes read its current quota. The sidebar summary
    // uses history mode and would otherwise never show Antigravity.
    let agy = antigravity_quota(antigravity_program(&config));
    let (mut usage, agy) = if live {
        let rpc = OmpService::new(OmpLaunch { executable: path.clone().into(), ..OmpLaunch::default() });
        let accounts: Vec<_> = HARNESSES.iter().filter_map(|row| (row.account)(config.harness.executables.get(row.id).cloned())).collect();
        let (report, inventory, agy) = tokio::join!(quota::fetch_live(&path), subscription_accounts(&rpc, &accounts), agy);
        let mut usage = read(report);
        quota::merge(&mut usage, inventory);
        (usage, agy)
    } else {
        let (report, agy) = tokio::join!(quota::fetch_history(&path), agy);
        (read(report), agy)
    };
    if let Ok(agy) = agy {
        merge_antigravity(&mut usage, agy, omgui_util::time::now_ms());
    }
    export(usage, show_summary)
}

#[napi]
pub(crate) async fn usage_redeem_reset(data_dir: String, target: String) -> Result<()> {
    let target = quota::ResetTarget::parse(&target).ok_or_else(|| Error::new(Status::InvalidArg, "Invalid usage reset target"))?;
    let lease = Lease::acquire(data_dir).await?;
    let dir = lease.data_dir().to_owned();
    let path = blocking(move || config(&dir).map(|config| program(&config))).await?;
    quota::redeem_reset(&path, &target).await.map_err(Error::from_reason)
}

#[cfg(test)]
mod tests {
    use super::*;
    use antigravity::usage::QuotaLimit;

    #[tokio::test]
    async fn usage_requests_validate_before_consulting_the_configured_program() {
        crate::runtime::test_host::with_workspace(async |dir| {
            std::fs::write(Path::new(dir).join("config.toml"), "[").unwrap();
            let invalid = usage_report(dir.into(), "cached".into()).await.unwrap_err();
            assert_eq!(invalid.status, Status::InvalidArg);
            let invalid = usage_redeem_reset(dir.into(), "example/0".into()).await.unwrap_err();
            assert_eq!(invalid.status, Status::InvalidArg);

            let message = "Could not read the workspace configuration.";
            for mode in ["live", "history"] {
                assert_eq!(usage_report(dir.into(), mode.into()).await.unwrap_err().reason, message);
            }
            assert_eq!(usage_redeem_reset(dir.into(), "example/1".into()).await.unwrap_err().reason, message);
        }).await;
    }

    fn agy_sample() -> Vec<QuotaLimit> {
        vec![QuotaLimit {
            label: "Gemini Models · 5h".into(),
            window: "5h",
            fraction: 0.4,
            resets_at: Some(1_800_000_000_000),
        }]
    }

    #[test]
    fn configured_antigravity_executable_falls_back_to_agy() {
        let mut config = Config::default();
        assert_eq!(antigravity_program(&config), PathBuf::from("agy"));
        config.harness.executables.insert("antigravity".into(), PathBuf::from("/custom/agy"));
        assert_eq!(antigravity_program(&config), PathBuf::from("/custom/agy"));
    }

    #[test]
    fn merge_creates_antigravity_provider_when_absent_and_preserves_omp_on_empty() {
        let mut usage = quota::parse(r#"{"generatedAt":1700000000000,"reports":[{"provider":"anthropic","metadata":{"email":"a@example.test"},"limits":[{"window":{"id":"5h"},"amount":{"usedFraction":0.2}}]}]}"#).unwrap();
        merge_antigravity(&mut usage, Vec::new(), 1_750_000_000_000);
        assert_eq!(usage.providers.len(), 1);
        assert_eq!(usage.providers[0].accounts[0].limits[0].fraction, Some(0.2));

        merge_antigravity(&mut usage, agy_sample(), 1_750_000_000_000);
        assert_eq!(usage.providers.len(), 2);
        let agy = &usage.providers[1];
        assert_eq!(agy.id, "antigravity");
        assert_eq!(agy.name, "Antigravity");
        assert_eq!(agy.accounts.len(), 1);
        assert_eq!(agy.accounts[0].label, "Email unavailable");
        assert_eq!(agy.accounts[0].limits.len(), 1);
        assert_eq!(agy.accounts[0].limits[0].window, "5h");
        assert_eq!(agy.accounts[0].limits[0].fraction, Some(0.4));
        assert_eq!(agy.accounts[0].limits[0].reported_at, Some(1_750_000_000_000));
    }

    #[test]
    fn merge_updates_single_existing_antigravity_account_or_adds_when_ambiguous() {
        let mut single = quota::parse(r#"{"accountsWithoutUsage":[{"provider":"google-antigravity","email":"alice@example.org"}]}"#).unwrap();
        merge_antigravity(&mut single, agy_sample(), 1_750_000_000_000);
        assert_eq!(single.providers.len(), 1);
        assert_eq!(single.providers[0].accounts.len(), 1);
        assert_eq!(single.providers[0].accounts[0].label, "a•••@e•••.org");
        assert_eq!(single.providers[0].accounts[0].limits.len(), 1);
        assert_eq!(single.providers[0].accounts[0].limits[0].fraction, Some(0.4));

        let mut multi = quota::parse(r#"{"accountsWithoutUsage":[
            {"provider":"google-antigravity","email":"alice@example.org"},
            {"provider":"google-antigravity","email":"bob@example.org"}
        ]}"#).unwrap();
        merge_antigravity(&mut multi, agy_sample(), 1_750_000_000_000);
        assert_eq!(multi.providers.len(), 1);
        assert_eq!(multi.providers[0].accounts.len(), 3);
        assert!(multi.providers[0].accounts[0].limits.is_empty());
        assert!(multi.providers[0].accounts[1].limits.is_empty());
        assert_eq!(multi.providers[0].accounts[2].label, "Email unavailable");
        assert_eq!(multi.providers[0].accounts[2].limits.len(), 1);
    }
}
