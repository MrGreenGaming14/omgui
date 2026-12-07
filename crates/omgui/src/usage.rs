mod inventory;
mod sidebar;
pub(super) use sidebar::compact;

use std::collections::BTreeSet;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;
use iced::widget::{column, container, row};
use iced::{Alignment, Element, Fill, Subscription, Task};
use omgui_util::time::{ago, now_ms};
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;
use crate::app::{App, Message};
use crate::kit::icons::Icon;
use crate::kit::text::capitalized;
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, sp, width};
use crate::kit::widgets::{card, collapsible, icon_button, label, meter as bar, scrollable, section_header, text_button};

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
}

const REFRESH: Duration = Duration::from_secs(300);
#[derive(Clone, Debug)]
pub struct Limit { label: String, window: String, fraction: Option<f32>, resets_at: Option<i64> }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AccountSource { Report, UnlinkedReport, SignedIn, UnlinkedSignIn }

#[derive(Clone)]
struct Email(String);

impl fmt::Debug for Email {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("Email(..)") }
}

#[derive(Clone, Debug)]
pub struct Account { label: String, email: Option<Email>, source: AccountSource, reset_target: Option<ResetTarget>, limits: Vec<Limit>, resets: (u64, u64) }
#[derive(Clone, Debug)]
pub struct Provider { id: String, name: String, accounts: Vec<Account>, capacity: Option<String> }
#[derive(Clone, Debug)]
pub struct Usage { generated_at: i64, providers: Vec<Provider>, report_error: Option<String> }
pub fn parse(json: &str) -> Result<Usage, String> {
    let root: Value = serde_json::from_str(json).map_err(|error| format!("omp usage printed invalid JSON at line {}, column {}.", error.line(), error.column()))?;
    let mut providers: Vec<Provider> = Vec::new();
    for report in root["reports"].as_array().into_iter().flatten() {
        let id = report["provider"].as_str().and_then(display_text).unwrap_or("unknown");
        let accounts = &mut provider_entry(&mut providers, id).accounts;
        let meta = &report["metadata"];
        let (label, email) = report_identity(meta);
        let reset_target = ResetTarget::from_credential(id, &meta["credentialId"]);
        let limits = report["limits"].as_array().into_iter().flatten().map(|l| {
            let window = l["window"]["id"].as_str().and_then(display_text).unwrap_or("");
            let fallback = if window.is_empty() { "Limit" } else { window };
            Limit { label: l["label"].as_str().and_then(display_text).unwrap_or(fallback).into(), window: window.into(), fraction: used_fraction(&l["amount"]), resets_at: l["window"]["resetsAt"].as_i64() }
        });
        let credits = &report["resetCredits"];
        accounts.push(Account { label, email, source: AccountSource::Report, reset_target, limits: limits.collect(), resets: (credits["availableCount"].as_u64().unwrap_or(0), credits["redeemableCount"].as_u64().unwrap_or(0)) });
    }
    for account in root["accountsWithoutUsage"].as_array().into_iter().flatten() {
        let id = account["provider"].as_str().and_then(display_text).unwrap_or("unknown");
        let accounts = &mut provider_entry(&mut providers, id).accounts;
        let (label, email) = report_identity(account);
        let reset_target = ResetTarget::from_credential(id, &account["credentialId"]);
        accounts.push(Account { label, email, source: AccountSource::SignedIn, reset_target, limits: Vec::new(), resets: (0, 0) });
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
    // Unknown account labels are not necessarily names. Accept human words,
    // not opaque handles, credential syntax, or numbered account placeholders.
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
    // Sign-in labels can wrap the mailbox in a display name or other metadata.
    // Don't pick an identity when the string includes more than one address.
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
fn used_fraction(amount: &Value) -> Option<f32> {
    amount["usedFraction"].as_f64()
        .or_else(|| {
            let limit = amount["limit"].as_f64().filter(|limit| *limit > 0.0)?;
            Some(amount["used"].as_f64()? / limit)
        })
        .or_else(|| match amount["unit"].as_str() { Some("percent") => amount["used"].as_f64().map(|used| used / 100.0), _ => None })
        .or_else(|| amount["remainingFraction"].as_f64().map(|remaining| (1.0 - remaining).max(0.0)))
        .map(|fraction| fraction as f32)
}
fn provider_name(id: &str) -> String {
    let known = match id { "anthropic" => "Anthropic", "openai-codex" => "OpenAI Codex", "openai" => "OpenAI", "google" => "Google", "gemini" => "Gemini", _ => "" };
    if known.is_empty() { capitalized(id) } else { known.into() }
}
async fn omp(program: PathBuf, args: Vec<String>, failure: &str) -> Result<String, String> {
    // CLI diagnostics may include credentials from the request or provider response.
    omgui_util::exec::run_checked(omgui_util::exec::command(&program, &args, &[], None)).await.map_err(|_| failure.to_owned())
}
fn until(ms: i64) -> String {
    let m = (ms / 60_000).max(0);
    match (m / 1440, (m / 60) % 24) { (0, 0) => format!("{}m", m % 60), (0, h) => format!("{h}h {}m", m % 60), (d, h) => format!("{d}d {h}h") }
}

#[derive(Default)]
pub struct State {
    usage: Option<Result<Usage, String>>, loading: bool, collapsed: BTreeSet<String>, spending: Option<ResetTarget>,
    sidebar_open: bool, expanded_providers: BTreeSet<String>,
}
#[derive(Clone, Debug)]
pub enum Msg { Refresh, Loaded(Result<Usage, String>), Toggle(String), ToggleSidebar, ToggleProvider(String), Spend(ResetTarget), Spent(Result<(), String>), Close }
pub fn boot(app: &mut App) -> Task<Message> { refresh(app) }
pub fn subscription(_app: &App) -> Subscription<Message> { iced::time::every(REFRESH).map(|_| Message::Usage(Msg::Refresh)) }
pub fn refresh(app: &mut App) -> Task<Message> {
    app.usage.loading = true;
    let program = app.services.harnesses.program(omgui_harness::omp::HARNESS);
    let backend = app.services.models.clone();
    Task::perform(async move {
        let fetch = async { omp(program, vec!["usage".into(), "--json".into()], "Could not read usage from omp.").await.and_then(|json| parse(&json)) };
        let (report, accounts) = tokio::join!(fetch, backend.subscription_accounts());
        let mut usage = match report {
            Ok(usage) => usage,
            Err(error) if accounts.is_empty() => return Err(error),
            Err(error) => Usage { providers: Vec::new(), generated_at: 0, report_error: Some(error) },
        };
        inventory::merge(&mut usage, accounts);
        Ok(usage)
    }, |r| Message::Usage(Msg::Loaded(r)))
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let s = &mut app.usage;
    match msg {
        Msg::Refresh => return refresh(app),
        Msg::Loaded(result) => (s.loading, s.usage) = (false, Some(result)),
        Msg::Toggle(id) => if !s.collapsed.remove(&id) { s.collapsed.insert(id); },
        Msg::ToggleSidebar => s.sidebar_open = !s.sidebar_open,
        Msg::ToggleProvider(id) => if !s.expanded_providers.remove(&id) { s.expanded_providers.insert(id); },
        Msg::Spend(target) => {
            s.spending = Some(target.clone());
            let program = app.services.harnesses.program(omgui_harness::omp::HARNESS);
            let args = vec!["usage".into(), "reset".into(), target.0];
            return Task::perform(async move { omp(program, args, "Could not use a reset.").await.map(drop) }, |r| Message::Usage(Msg::Spent(r)));
        }
        Msg::Spent(result) => return { (s.spending, s.usage) = (None, result.err().map(Err).or(s.usage.take())); refresh(app) },
        Msg::Close => crate::shell::windows::close_overlay(app),
    }
    Task::none()
}

pub fn view(app: &App) -> Element<'_, Message> {
    let (s, now) = (&app.usage, now_ms());
    let updated = match &s.usage { _ if s.loading => "Updating…".to_owned(), Some(Ok(usage)) if usage.generated_at > 0 => format!("Updated {}", ago(now, usage.generated_at)), _ => String::new() };
    let actions = [label(updated, T::Caption, Tone::Faint).into(), text_button("Refresh", ButtonKind::Ghost, Some(Message::Usage(Msg::Refresh))), icon_button(Icon::X, "Close", Some(Message::Usage(Msg::Close)))];
    let note = |t: &str| -> Element<'_, Message> { label(t.to_owned(), T::Body, Tone::Muted).into() };
    let mut body: Vec<Element<'_, Message>> = Vec::new();
    if let Some(session) = app.sessions.active() {
        if let Some(stats) = &session.stats {
            let t = &stats.tokens;
            let line = format!("Session: ${:.4} · {} tokens (in {}, out {}, cache r/w {}/{})", stats.cost, t.total, t.input, t.output, t.cache_read, t.cache_write);
            body.push(card(label(line, T::Caption, Tone::Normal)).width(Fill).into());
        }
        let goal = session.dom.root().and_then(|root| {
            let obj = root.str_attr("x-goal-objective").filter(|s| !s.is_empty())?;
            Some((
                root.str_attr("x-goal-status").filter(|s| !s.is_empty()).unwrap_or("active"),
                obj,
                root.int_attr("x-goal-tokens").unwrap_or(0) as u64,
                root.int_attr("x-goal-budget").filter(|b| *b > 0).map(|b| b as u64),
            ))
        });
        if let Some((status, objective, used, budget)) = goal {
            let text = match budget {
                Some(b) => format!("Goal ({status}): {objective} · {used}/{b} tokens"),
                None => format!("Goal ({status}): {objective} · {used} tokens"),
            };
            body.push(card(label(text, T::Caption, Tone::Normal)).width(Fill).into());
        }
    }
    match &s.usage {
        None => body.push(note("Reading subscriptions and usage…")),
        Some(Err(error)) => body.push(note(error.as_str())),
        Some(Ok(usage)) => {
            if let Some(error) = &usage.report_error { body.push(note(error)); }
            if usage.providers.is_empty() { body.push(note("No subscriptions or usage reported.")); }
            body.extend(usage.providers.iter().map(|p| provider(s, p, now)));
        }
    }
    let body = column(body).spacing(sp(Sp::M));
    let window = column![section_header("Usage", actions), scrollable(body)].spacing(sp(Sp::M));
    container(window).padding(sp(Sp::L)).style(style::container(Surface::Popup)).width(width(LayoutRole::DialogWidth)).max_height(width(LayoutRole::TallHeight)).into()
}
fn used(fraction: Option<f32>) -> (String, Tone) {
    match fraction {
        Some(f) => (format!("{:.0}% used", f * 100.0), if f >= 1.0 { Tone::Danger } else if f >= 0.5 { Tone::Warn } else { Tone::Muted }),
        None => ("Not reported".into(), Tone::Faint),
    }
}
fn provider<'a>(s: &'a State, p: &'a Provider, now: i64) -> Element<'a, Message> {
    let title = if p.accounts.iter().any(|a| matches!(a.source, AccountSource::UnlinkedReport | AccountSource::UnlinkedSignIn)) {
        format!("{} · accounts and unlinked entries", p.name)
    } else {
        match p.accounts.len() { 1 => format!("{} · 1 account", p.name), n => format!("{} · {n} accounts", p.name) }
    };
    collapsible(title, !s.collapsed.contains(&p.id), Message::Usage(Msg::Toggle(p.id.clone())), || {
        let capacity = p.capacity.as_deref().map(|c| label(c, T::Caption, Tone::Faint));
        column(p.accounts.iter().map(|a| account(s, a, now))).push(capacity).spacing(sp(Sp::S)).into()
    })
}
fn account<'a>(s: &'a State, a: &'a Account, now: i64) -> Element<'a, Message> {
    let reported = matches!(a.source, AccountSource::Report | AccountSource::UnlinkedReport);
    let resets = reported.then(|| {
        let text = match a.resets { (0, _) => "No saved resets".to_owned(), (1, 0) => "1 saved reset".to_owned(), (n, 0) => format!("{n} saved resets"), (n, usable) => format!("{n} saved resets, {usable} usable now") };
        label(text, T::Caption, Tone::Muted)
    });
    let spend = a.reset_target.as_ref().filter(|_| reported && a.resets.1 > 0).map(|target| {
        let busy = s.spending.as_ref() == Some(target);
        text_button(if busy { "Using…" } else { "Use a reset" }, ButtonKind::Secondary, (!busy).then(|| Message::Usage(Msg::Spend(target.clone()))))
    });
    let head = row![label(a.label.as_str(), T::Body, Tone::Normal).width(Fill), resets].push(spend);
    let status = match a.source {
        AccountSource::UnlinkedReport => Some("Unlinked quota report"),
        AccountSource::UnlinkedSignIn => Some("Unlinked sign-in"),
        AccountSource::Report | AccountSource::SignedIn => None,
    }.map(|text| label(text, T::Caption, Tone::Faint));
    let limits = a.limits.iter().map(|l| {
        let (usage, tone) = used(l.fraction);
        let resets = l.resets_at.map(|at| label(format!("Resets in {}", until(at - now)), T::Caption, Tone::Faint));
        let title = row![label(l.label.as_str(), T::Label, Tone::Normal).width(Fill), label(usage, T::Label, tone)];
        column![title].push(l.fraction.map(bar)).push(resets).spacing(sp(Sp::Xs)).into()
    });
    let no_limits = a.limits.is_empty().then(|| label("Quota not reported", T::Label, Tone::Faint));
    card(column![head.spacing(sp(Sp::S)).align_y(Alignment::Center)].push(status).extend(limits).push(no_limits).spacing(sp(Sp::M))).width(Fill).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_accounts_by_provider_and_reads_limits() {
        let usage = parse(r#"{"generatedAt": 1000, "reports": [
            {"provider": "anthropic", "metadata": {"orgName": "Personal", "credentialId": "c1"}, "resetCredits": {"availableCount": 3, "redeemableCount": 1},
             "limits": [{"label": "5 Hour", "window": {"id": "5h"}, "amount": {"usedFraction": 0.03}}, {"label": "7 Day", "window": {"id": "7d"}, "amount": {"used": 51, "limit": 100}}]},
            {"provider": "anthropic", "metadata": {"orgName": "Personal", "credentialId": 2}, "limits": [{"label": "7 Day", "window": {"id": "7d"}, "amount": {}}]},
            {"provider": "openai-codex", "metadata": {"accountId": "private-account-id"}, "limits": []},
            {"provider": "anthropic", "metadata": {"orgName": "Personal", "email": "work@example.com"}, "limits": []}],
          "accountsWithoutUsage": [{"provider": "anthropic", "orgName": "Personal", "credentialId": 4}, {"provider": "gemini", "accountId": "unreported-private-id"}],
          "capacity": {"anthropic": [{"window": "7d", "accounts": 2, "usedAccounts": 0.7}, {"window": "5h", "accounts": 2}]}}"#).expect("parse");
        let anthropic = &usage.providers[0];
        let accounts: Vec<_> = anthropic.accounts.iter().map(|a| (a.label.as_str(), a.reset_target.as_ref().map(|t| t.0.as_str()), a.resets, a.limits.last().and_then(|l| l.fraction))).collect();
        assert_eq!(accounts, [("Personal", Some("anthropic/c1"), (3, 1), Some(0.51)), ("Personal", Some("anthropic/2"), (0, 0), None), ("w•••@e•••.com", None, (0, 0), None), ("Personal", Some("anthropic/4"), (0, 0), None)]);
        assert_eq!(usage.providers[1].accounts[0].label, "Email unavailable");
        assert_eq!((usage.providers[2].name.as_str(), usage.providers[2].accounts[0].label.as_str()), ("Gemini", "Email unavailable"));
        assert_eq!((usage.providers[1].name.as_str(), anthropic.capacity.as_deref()), ("OpenAI Codex", Some("7d 35% used")));
        for (ms, want) in [(35 * 60_000, "35m"), (275 * 60_000, "4h 35m"), (60 * 60 * 60_000, "2d 12h")] { assert_eq!(until(ms), want) }
    }

    #[test]
    fn masks_short_unicode_and_tagged_mailboxes_without_using_sensitive_fallbacks() {
        let usage = parse(r#"{"accountsWithoutUsage":[
            {"provider":"p","email":"x+y@z.io","orgName":"Personal"},
            {"provider":"p","email":"e\u0301@例"},
            {"provider":"p","email":"e\u0301lodie+notes@例子.example.fr"},
            {"provider":"p","orgName":"Billing for alice@example.org","displayName":"Study Group"},
            {"provider":"p","orgName":"Secret Workspace","accountId":"Secret Workspace"},
            {"provider":"p","displayName":"account-02f8ddd7-3700-4aa0"},
            {"provider":"p","orgName":"Account 5"},
            {"provider":"p","orgName":"sk-live-short"},
            {"provider":"p","displayName":"Contact alice@example.org • backup bob@example.org"}
        ]}"#).unwrap();
        let labels: Vec<_> = usage.providers[0].accounts.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(labels, [
            "•••@•••.io", "•••@•••", "e\u{301}•••@例•••.fr", "Study Group",
            "Email unavailable", "Email unavailable", "Email unavailable", "Email unavailable", "Email unavailable",
        ]);
        let debug = format!("{usage:?}");
        for secret in ["x+y@z.io", "notes", "alice@example.org", "bob@example.org", "Secret Workspace", "account-02f8ddd7-3700-4aa0", "sk-live-short"] {
            assert!(!debug.contains(secret));
        }
    }

    #[test]
    fn full_usage_shows_accounts_and_windows_before_expanding_anything() {
        let mut test = App::test("omp");
        let data = parse(r#"{"reports":[
            {"provider":"anthropic","metadata":{"email":"alice@example.org","credentialId":"private-credential"},"resetCredits":{"availableCount":1,"redeemableCount":1},
             "limits":[{"label":"Five hours","window":{"id":"5h"},"amount":{"usedFraction":0}},{"label":"Seven days","window":{"id":"7d"},"amount":{"usedFraction":0.41}}]},
            {"provider":"anthropic","metadata":{"orgName":"Shared"},"limits":[{"label":"Daily quota","window":{"id":"1d","resetsAt":1}}]},
            {"provider":"openai-codex","metadata":{"accountId":"private-account-id"}}
        ], "accountsWithoutUsage":[{"provider":"openai-codex","credentialId":"private-unreported-credential"}]}"#).unwrap();
        let mut data = data;
        inventory::merge(&mut data, vec![omgui_models::service::SubscriptionAccount {
            provider: "anthropic".into(), service: "Anthropic".into(), account: Some("Shared".into()), credential_id: Some(2),
        }]);
        test.send(Message::Usage(Msg::Loaded(Ok(data))));
        let mut ui = iced_test::Simulator::new(view(&test.app));
        for text in ["Anthropic · accounts and unlinked entries", "a•••@e•••.org", "Shared", "Unlinked quota report", "Use a reset", "Five hours", "0% used", "Seven days", "41% used", "Daily quota", "Not reported", "Resets in 0m", "OpenAI Codex · 2 accounts", "Email unavailable", "Quota not reported"] {
            assert!(ui.find(text).is_ok(), "missing {text}");
        }
        for text in ["alice@example.org", "private-credential", "private-account-id", "private-unreported-credential"] {
            assert!(ui.find(text).is_err());
        }
        ui.click("Anthropic · accounts and unlinked entries").unwrap();
        for msg in ui.into_messages().collect::<Vec<_>>() { test.send(msg); }
        let mut ui = iced_test::Simulator::new(view(&test.app));
        assert!(ui.find("a•••@e•••.org").is_err());
        assert!(ui.find("Unlinked quota report").is_err());
        assert!(ui.find("Email unavailable").is_ok());
        assert!(ui.find("Use a reset").is_err());
    }

    fn sidebar(app: &App) -> iced_test::Simulator<'_, Message> {
        iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(260.0, 400.0), crate::shell::sidebar::view(app))
    }

    fn sidebar_click(app: &App, target: &str) -> Vec<Message> {
        let mut ui = sidebar(app);
        if ui.find(target).unwrap().visible_bounds().is_none() {
            let top = ui.find("OpenAI Codex").unwrap().visible_bounds().unwrap();
            ui.point_at(top.center());
            ui.simulate([iced::Event::Mouse(iced::mouse::Event::WheelScrolled {
                delta: iced::mouse::ScrollDelta::Pixels { x: 0.0, y: -400.0 },
            })]);
        }
        ui.click(target).unwrap();
        ui.into_messages().collect()
    }

    fn assert_meters(ui: &mut iced_test::Simulator<'_, Message>, id: &str, meters: [&str; 2]) {
        use iced_test::selector::Candidate;
        let entry = ui.find(iced::widget::Id::from(format!("usage-sidebar-{id}"))).unwrap().bounds();
        for meter in meters {
            // Sibling rows can report the same percentage; scope each check to its own item.
            assert!(ui.find(|candidate: Candidate<'_>| match candidate {
                Candidate::Text { content, bounds, .. }
                    if content == meter && entry.contains(bounds.center()) => Some(()),
                _ => None,
            }).is_ok(), "{id} is missing {meter}");
        }
    }

    #[test]
    fn sidebar_usage_preserves_independent_provider_expansion_and_shows_each_window() {
        let mut test = App::test("omp");
        let data = parse(r#"{"reports":[
            {"provider":"openai-codex","metadata":{"email":"personal@example.net"},"limits":[{"window":{"id":"5h"},"amount":{"usedFraction":0}}]},
            {"provider":"openai-codex","metadata":{"email":"work@example.org"},"limits":[{"window":{"id":"7d"},"amount":{"usedFraction":0.91}}]},
            {"provider":"anthropic","metadata":{"email":"studio@example.org"},"limits":[
                {"window":{"id":"5h"},"amount":{"usedFraction":0.12}},{"window":{"id":"7d"},"amount":{"usedFraction":0.75}},
                {"window":{"id":"1d"},"amount":{"usedFraction":0.99}}]},
            {"provider":"anthropic","metadata":{"email":"billing@example.net"},"limits":[
                {"window":{"id":"5h"},"amount":{"usedFraction":0.42}},{"window":{"id":"7d"},"amount":{"usedFraction":0.17}}]}
        ]}"#).unwrap();
        test.send(Message::Usage(Msg::Loaded(Ok(data))));

        {
            let mut ui = sidebar(&test.app);
            assert_meters(&mut ui, "root", ["5h 42%", "7d 91%"]);
            for hidden in ["OpenAI Codex", "Anthropic", "Details"] { assert!(ui.find(hidden).is_err()); }
        }
        for msg in sidebar_click(&test.app, "Usage") { test.send(msg); }
        {
            let mut ui = sidebar(&test.app);
            assert_meters(&mut ui, "provider:openai-codex", ["5h 0%", "7d 91%"]);
            assert_meters(&mut ui, "provider:anthropic", ["5h 42%", "7d 75%"]);
            assert!(ui.find("Details").unwrap().visible_bounds().is_some());
            for hidden in ["p•••@e•••.net", "s•••@e•••.org"] { assert!(ui.find(hidden).is_err()); }
        }
        for msg in sidebar_click(&test.app, "OpenAI Codex") { test.send(msg); }
        {
            let mut ui = sidebar(&test.app);
            assert_meters(&mut ui, "account:openai-codex:0", ["5h 0%", "7d —"]);
            assert_meters(&mut ui, "account:openai-codex:1", ["5h —", "7d 91%"]);
            assert!(ui.find("s•••@e•••.org").is_err());
        }
        for msg in sidebar_click(&test.app, "Anthropic") { test.send(msg); }
        {
            let mut ui = sidebar(&test.app);
            assert_meters(&mut ui, "account:anthropic:0", ["5h 12%", "7d 75%"]);
            assert_meters(&mut ui, "account:anthropic:1", ["5h 42%", "7d 17%"]);
            assert!(ui.find("p•••@e•••.net").is_ok());
            for private in ["personal@example.net", "work@example.org", "studio@example.org", "billing@example.net", "Account 1", "Account 2"] {
                assert!(ui.find(private).is_err(), "the sidebar exposed {private}");
            }
        }
        for target in ["OpenAI Codex", "Usage"] {
            for msg in sidebar_click(&test.app, target) { test.send(msg); }
        }
        assert!(sidebar(&test.app).find("Anthropic").is_err());
        for msg in sidebar_click(&test.app, "Usage") { test.send(msg); }
        {
            let mut ui = sidebar(&test.app);
            assert!(ui.find("p•••@e•••.net").is_err());
            assert!(ui.find("b•••@e•••.net").is_ok());
        }
        for msg in sidebar_click(&test.app, "s•••@e•••.org") { test.send(msg); }
        assert_eq!(test.app.shell.windows.overlay, Some(crate::shell::windows::Overlay::Usage));
    }

    #[test]
    fn sidebar_usage_scrolls_to_later_accounts_without_moving_commands() {
        let mut test = App::test("omp");
        let reports: Vec<_> = (1..=30).map(|n| serde_json::json!({"provider":"anthropic","metadata":{"orgName":format!("Org {n}")}})).collect();
        let data = parse(&serde_json::json!({"reports":reports}).to_string()).unwrap();
        test.send(Message::Usage(Msg::Loaded(Ok(data))));
        for target in ["Usage", "Anthropic"] {
            for msg in sidebar_click(&test.app, target) { test.send(msg); }
        }
        let mut ui = sidebar(&test.app);
        let first = ui.find("Org 1").unwrap().visible_bounds().unwrap();
        let commands = ui.find("Commands").unwrap().visible_bounds().unwrap();
        let usage = ui.find("Usage").unwrap().visible_bounds().unwrap();
        assert!(ui.find("Org 30").unwrap().visible_bounds().is_none());
        ui.point_at(first.center());
        ui.simulate([iced::Event::Mouse(iced::mouse::Event::WheelScrolled {
            delta: iced::mouse::ScrollDelta::Pixels { x: 0.0, y: -10_000.0 },
        })]);
        assert!(ui.find("Org 1").unwrap().visible_bounds().is_none());
        assert!(ui.find("Org 30").unwrap().visible_bounds().is_some());
        assert_eq!(ui.find("Usage").unwrap().visible_bounds(), Some(usage));
        assert_eq!(ui.find("Commands").unwrap().visible_bounds(), Some(commands));
        ui.click("Commands").unwrap();
        for msg in ui.into_messages().collect::<Vec<_>>() { test.send(msg); }
        assert!(test.app.shell.palette.is_open());
    }
}
