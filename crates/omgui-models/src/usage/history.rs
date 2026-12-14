use std::collections::BTreeMap;
use std::path::Path;

use super::{Account, AccountSource, Limit, Usage, account_identity, decode, display_text, email_in, omp, provider_entry, valid_fraction};

/// The launcher reads OMP's persisted history without probing provider endpoints.
pub async fn fetch_history(program: &Path) -> Result<Usage, String> {
    let args = ["usage", "--history", "--days", "1", "--json"].map(str::to_owned);
    parse(&omp(program, &args, "Could not read recorded usage from omp.").await?)
}

fn window_id<'a>(window: &'a str, id: &str) -> &'a str {
    if ["5h", "5 hour", "5 hours"].iter().any(|label| window.eq_ignore_ascii_case(label)) {
        "5h"
    } else if ["7d", "7 day", "7 days"].iter().any(|label| window.eq_ignore_ascii_case(label)) {
        "7d"
    } else if window.is_empty() {
        // Some entries only recorded the limit ID (not the window's display label).
        match id.rsplit(':').next() {
            Some("5h") => "5h",
            Some("7d") => "7d",
            _ => window,
        }
    } else {
        window
    }
}

fn parse(json: &str) -> Result<Usage, String> {
    let root = decode(json)?;
    let entries = root["entries"].as_array().ok_or("omp did not return usage history.")?;
    let mut accounts = BTreeMap::<_, BTreeMap<_, _>>::new();
    for entry in entries {
        let Some(provider) = entry["provider"].as_str().and_then(display_text) else { continue };
        let Some(account) = entry["accountKey"].as_str() else { continue };
        let Some(id) = entry["limitId"].as_str() else { continue };
        let Some(at) = entry["recordedAt"].as_i64().filter(|&at| at > 0) else { continue };
        let row = accounts.entry((provider, account)).or_default().entry(id).or_insert((at, entry));
        if at >= row.0 { *row = (at, entry); }
    }
    let mut report = Usage::default();
    for ((provider, _account), windows) in accounts {
        let email = windows.values().filter_map(|(at, entry)| Some((*at, email_in(entry["email"].as_str()?)?)))
            .max_by_key(|(at, _)| *at).map(|(_, email)| email);
        let (label, email) = account_identity(email, []);
        let limits = windows.into_iter().map(|(id, (at, entry))| {
            report.generated_at = report.generated_at.max(at);
            let window = window_id(entry["windowLabel"].as_str().and_then(display_text).unwrap_or_default(), id);
            Limit {
                label: entry["label"].as_str().and_then(display_text).unwrap_or("Limit").into(),
                window: window.into(),
                fraction: entry["usedFraction"].as_f64().and_then(valid_fraction),
                resets_at: entry["resetsAt"].as_i64(),
                reported_at: Some(at),
                stale: false,
            }
        }).collect();
        provider_entry(&mut report.providers, provider).accounts.push(Account {
            label, email, source: AccountSource::Report, reset_target: None, reset_reported_at: None, limits, resets: (0, 0),
        });
    }
    Ok(report)
}
