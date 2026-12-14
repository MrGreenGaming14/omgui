//! Provider quota windows reported by OMP, together with signed-in account inventory.
mod history;
mod inventory;

use std::fmt;
use std::path::Path;
use std::time::Duration;

use omgui_util::workload::{Owner, track_tokio};
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;

pub use history::fetch_history;
pub use inventory::merge;

#[derive(Clone, PartialEq)]
pub struct ResetTarget(String);

impl fmt::Debug for ResetTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("ResetTarget(..)") }
}

impl ResetTarget {
    fn matches(&self, provider: &str, credential_id: i64) -> bool {
        self.0.rsplit_once('/').is_some_and(|(source, id)| source == provider && id.parse::<i64>() == Ok(credential_id))
    }

    fn from_credential(provider: &str, credential: &Value) -> Option<Self> {
        if let Some(id) = credential.as_str().filter(|id| !id.is_empty()) {
            Some(Self(format!("{provider}/{id}")))
        } else {
            credential.as_i64().map(|id| Self(format!("{provider}/{id}")))
        }
    }

    /// Targets exposed as redeemable by the current OMP CLI use a positive integer credential ID.
    pub fn parse(value: &str) -> Option<Self> {
        let (provider, id) = value.split_once('/')?;
        (!provider.is_empty() && provider.len() <= 128
            && provider.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            && id.bytes().all(|c| c.is_ascii_digit()) && id.parse::<i64>().is_ok_and(|id| id > 0))
            .then(|| Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str { &self.0 }
}

#[derive(Clone, Debug)]
pub struct Limit {
    pub label: String,
    pub window: String,
    pub fraction: Option<f32>,
    pub resets_at: Option<i64>,
    pub reported_at: Option<i64>,
    pub stale: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountSource { Report, UnlinkedReport, SignedIn, UnlinkedSignIn }

#[derive(Clone)]
struct Email(String);

impl fmt::Debug for Email {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("Email(..)") }
}

#[derive(Clone, Debug)]
pub struct Account {
    pub label: String,
    email: Option<Email>,
    pub source: AccountSource,
    pub reset_target: Option<ResetTarget>,
    /// Timestamp of the reset-credit observation, independent of quota window timestamps.
    pub reset_reported_at: Option<i64>,
    pub limits: Vec<Limit>,
    pub resets: (u64, u64),
}

impl Account {
    pub fn new(source: AccountSource, limits: Vec<Limit>) -> Self {
        Self { label: "Email unavailable".to_owned(), email: None, source, reset_target: None, reset_reported_at: None, limits, resets: (0, 0) }
    }
}

#[derive(Clone, Debug)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub accounts: Vec<Account>,
    pub capacity: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Usage {
    pub generated_at: i64,
    pub providers: Vec<Provider>,
    pub report_error: Option<String>,
}

pub fn parse(json: &str) -> Result<Usage, String> {
    let root = decode(json)?;
    if !root["reports"].is_array() && !root["accountsWithoutUsage"].is_array() {
        return Err("omp did not return a usage report.".to_owned());
    }
    let mut providers: Vec<Provider> = Vec::new();
    for report in root["reports"].as_array().into_iter().flatten() {
        let id = report["provider"].as_str().and_then(display_text).unwrap_or("unknown");
        let accounts = &mut provider_entry(&mut providers, id).accounts;
        let meta = &report["metadata"];
        let (label, email) = report_identity(meta);
        let reset_target = ResetTarget::from_credential(id, &meta["credentialId"]);
        let reported_at = report["fetchedAt"].as_i64().filter(|&at| at > 0);
        let limits = report["limits"].as_array().into_iter().flatten().map(|l| {
            let window = l["window"]["id"].as_str().and_then(display_text).unwrap_or("");
            let fallback = if window.is_empty() { "Limit" } else { window };
            Limit { label: l["label"].as_str().and_then(display_text).unwrap_or(fallback).into(), window: window.into(), fraction: used_fraction(&l["amount"]), resets_at: l["window"]["resetsAt"].as_i64(), reported_at, stale: false }
        });
        let credits = &report["resetCredits"];
        accounts.push(Account { label, email, source: AccountSource::Report, reset_target,
            reset_reported_at: if report.get("fetchedAt").is_some() {
                report["fetchedAt"].as_i64().filter(|&at| at > 0)
            } else {
                root["generatedAt"].as_i64().filter(|&at| at > 0)
            },
            limits: limits.collect(), resets: (credits["availableCount"].as_u64().unwrap_or(0), credits["redeemableCount"].as_u64().unwrap_or(0)) });
    }
    for account in root["accountsWithoutUsage"].as_array().into_iter().flatten() {
        let id = account["provider"].as_str().and_then(display_text).unwrap_or("unknown");
        let accounts = &mut provider_entry(&mut providers, id).accounts;
        let (label, email) = report_identity(account);
        let reset_target = ResetTarget::from_credential(id, &account["credentialId"]);
        accounts.push(Account { label, email, source: AccountSource::SignedIn, reset_target, reset_reported_at: None, limits: Vec::new(), resets: (0, 0) });
    }
    for p in &mut providers {
        let Some(windows) = root["capacity"].get(&p.id).and_then(Value::as_array) else { continue };
        let parts: Vec<String> = windows.iter().filter_map(|w| {
            let accounts = w["accounts"].as_f64().filter(|n| *n > 0.0)?;
            let used = w["usedAccounts"].as_f64()? / accounts;
            let meter = w["meter"].as_str().and_then(display_text).map(|m| format!(" {m}")).unwrap_or_default();
            let window = w["window"].as_str().and_then(display_text).unwrap_or("");
            Some(format!("{window}{meter} {:.0}% used", used * 100.0))
        }).collect();
        p.capacity = (!parts.is_empty()).then(|| parts.join(" · "));
    }
    Ok(Usage { generated_at: root["generatedAt"].as_i64().unwrap_or_default(), providers, report_error: None })
}

fn decode(json: &str) -> Result<Value, String> {
    serde_json::from_str(json).map_err(|error| format!("omp usage printed invalid JSON at line {}, column {}.", error.line(), error.column()))
}

fn provider_entry<'a>(providers: &'a mut Vec<Provider>, id: &str) -> &'a mut Provider {
    let index = providers.iter().position(|p| p.id == id).unwrap_or_else(|| {
        providers.push(Provider { id: id.into(), name: provider_name(id), accounts: Vec::new(), capacity: None });
        providers.len() - 1
    });
    &mut providers[index]
}

fn display_text(value: &str) -> Option<&str> {
    Some(value.trim()).filter(|text| !text.is_empty() && !text.contains('@') && !text.chars().any(char::is_control))
}

fn report_identity(meta: &Value) -> (String, Option<Email>) {
    let display = meta["displayName"].as_str();
    let email = meta["email"].as_str().and_then(email_in).or_else(|| display.and_then(email_in));
    let names = [meta["orgName"].as_str(), display].into_iter().flatten().filter(|name| {
        !["credentialId", "accountId", "orgId", "organizationId", "apiKey", "token", "accessToken", "refreshToken"]
            .iter().filter_map(|key| meta[*key].as_str()).map(str::trim)
            .any(|secret| !secret.is_empty() && name.contains(secret))
    });
    account_identity(email, names)
}

fn account_identity<'a>(email: Option<&str>, names: impl IntoIterator<Item = &'a str>) -> (String, Option<Email>) {
    if let Some(email) = email {
        return (mask_email(email), Some(Email(email.to_owned())));
    }
    (names.into_iter().find_map(safe_account_name).unwrap_or("Email unavailable").to_owned(), None)
}

fn safe_account_name(value: &str) -> Option<&str> {
    let name = display_text(value)?;
    // Accept human words, not opaque handles or numbered account placeholders.
    let mut has_word = false;
    let mut after_account = false;
    if name.chars().count() > 64 { return None; }
    for word in name.split_whitespace() {
        if matches!(word, "&" | "and") { continue; }
        if word.bytes().all(|b| b.is_ascii_digit()) {
            if after_account || word.len() > 4 { return None; }
            continue;
        }
        if word.chars().count() > 24 || !word.chars().all(|c| c.is_alphabetic() || matches!(c, '\'' | '’' | '.')) {
            return None;
        }
        after_account = word.trim_end_matches('.').eq_ignore_ascii_case("account");
        has_word |= !after_account && word.chars().any(char::is_alphabetic);
    }
    has_word.then_some(name)
}

fn email_in(value: &str) -> Option<&str> {
    // Sign-in labels can wrap a mailbox in a display name. Don't guess when
    // the string includes more than one address.
    let mut addresses = value.split(|c: char| c.is_whitespace()
        || matches!(c, '<' | '>' | '(' | ')' | '[' | ']' | '"' | ',' | ';' | ':' | '=' | '·' | '—' | '–' | '|' | '，' | '；'))
        .map(|part| part.trim_end_matches('.'))
        .filter(|part| {
            let Some((local, domain)) = part.split_once('@') else { return false };
            let non_ascii = |c: char| !c.is_ascii() && !c.is_whitespace() && !c.is_control();
            !local.is_empty() && local.chars().all(|c| c.is_ascii_alphanumeric() || non_ascii(c) || ".!#$%&'*+-/=?^_`{}~".contains(c))
                && domain.split('.').all(|word| !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || non_ascii(c)))
        });
    let email = addresses.next()?;
    addresses.next().is_none().then_some(email)
}

fn mask_email(email: &str) -> String {
    fn initial(part: &str) -> &str {
        let mut characters = part.graphemes(true);
        let Some(first) = characters.next() else { return "" };
        if characters.next().is_some() && first.starts_with(char::is_alphanumeric) { first } else { "" }
    }
    let (local, domain) = email.split_once('@').expect("validated mailbox");
    let base = local.split_once('+').map_or(local, |(base, _)| base);
    let (hidden, suffix) = domain.rsplit_once('.').map_or((domain, ""), |(prefix, suffix)| {
        if suffix.len() <= 24 && suffix.chars().all(char::is_alphabetic) {
            (prefix, &domain[prefix.len()..])
        } else {
            (domain, "")
        }
    });
    let first_domain_label = hidden.split('.').next().unwrap_or(hidden);
    format!("{}•••@{}•••{suffix}", initial(base), initial(first_domain_label))
}

fn valid_fraction(value: f64) -> Option<f32> {
    let fraction = value as f32;
    (fraction.is_finite() && fraction >= 0.0).then_some(fraction)
}

fn used_fraction(amount: &Value) -> Option<f32> {
    valid_fraction(amount["usedFraction"].as_f64()
        .or_else(|| {
            let limit = amount["limit"].as_f64().filter(|limit| *limit > 0.0)?;
            Some(amount["used"].as_f64()? / limit)
        })
        .or_else(|| match amount["unit"].as_str() { Some("percent") => amount["used"].as_f64().map(|used| used / 100.0), _ => None })
        .or_else(|| amount["remainingFraction"].as_f64().filter(|remaining| (0.0..=1.0).contains(remaining)).map(|remaining| 1.0 - remaining))?)
}

fn provider_name(id: &str) -> String {
    let known = match id { "anthropic" => "Anthropic", "openai-codex" => "OpenAI Codex", "openai" => "OpenAI", "google" => "Google", "gemini" => "Gemini", _ => "" };
    if !known.is_empty() { return known.into(); }
    let mut chars = id.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

async fn omp(program: &Path, args: &[String], failure: &str) -> Result<String, String> {
    let command = omgui_util::exec::command(program, args, &[], None);
    // CLI diagnostics may include credentials from the request or provider response.
    let command = track_tokio(command, Owner::Job(format!("OMP {} {}", args[0], args[1]))).map_err(|_| failure.to_owned())?;
    tokio::time::timeout(Duration::from_secs(30), omgui_util::exec::run_checked(command))
        .await.map_err(|_| failure.to_owned())?.map_err(|_| failure.to_owned())
}

pub async fn fetch_live(program: &Path) -> Result<Usage, String> {
    let json = omp(program, &["usage".into(), "--json".into()], "Could not read usage from omp.").await?;
    parse(&json)
}

pub async fn redeem_reset(program: &Path, target: &ResetTarget) -> Result<(), String> {
    omp(program, &["usage".into(), "reset".into(), target.0.clone()], "Could not use a reset.").await.map(drop)
}
