mod inventory;
mod tree;

pub use tree::compact;

use omgui_ui_session::sessions::StateAccess as _;
use std::collections::BTreeSet;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;
use iced::widget::{Space, column, container, row, scrollable, text, tooltip};
use iced::{Alignment, Element, Fill, Subscription, Task};
use omgui_util::time::{ago, now_ms};
use omgui_util::workload::{Owner, track_tokio};
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;
use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::icons::Icon;
use omgui_ui_kit::text::capitalized;
use omgui_ui_kit::style::{self, ButtonKind, Surface, Tone};
use omgui_ui_kit::theme::{ColorRole as C, LayoutRole, RadiusRole, SpaceRole as Sp, TextRole as T, pad_x, sp, tokens, width};
use omgui_ui_kit::widgets::{card, collapsible, icon_button, label, meter as bar, section_header, text_button, tip};

const REFRESH: Duration = Duration::from_secs(300);
const SIDEBAR_PROVIDERS: usize = 5;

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
#[derive(Clone, Copy)]
struct Quota<'a> { account: &'a Account, limit: &'a Limit, fraction: f32 }
#[derive(Clone, Copy)]
struct FiveHour<'a> { provider: &'a Provider, quota: Option<Quota<'a>>, reported: usize }
fn five_hour(provider: &Provider) -> FiveHour<'_> {
    let mut result = FiveHour { provider, quota: None, reported: 0 };
    for account in &provider.accounts {
        for limit in account.limits.iter().filter(|limit| limit.window == "5h") {
            let Some(fraction) = limit.fraction else { continue };
            result.reported += 1;
            if result.quota.is_none_or(|quota| fraction > quota.fraction) {
                result.quota = Some(Quota { account, limit, fraction });
            }
        }
    }
    result
}
fn sidebar_providers(usage: &Usage) -> [Option<FiveHour<'_>>; SIDEBAR_PROVIDERS] {
    let mut ranked: [Option<FiveHour<'_>>; SIDEBAR_PROVIDERS] = [None; SIDEBAR_PROVIDERS];
    for provider in &usage.providers {
        let candidate = five_hour(provider);
        let Some(index) = ranked.iter().position(|slot| slot.is_none_or(|current| match (candidate.quota, current.quota) {
            (Some(a), Some(b)) => a.fraction > b.fraction,
            (Some(_), None) => true,
            _ => false,
        })) else { continue };
        ranked.copy_within(index..SIDEBAR_PROVIDERS - 1, index + 1);
        ranked[index] = Some(candidate);
    }
    ranked
}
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

fn used_fraction(amount: &Value) -> Option<f32> {
    amount["usedFraction"].as_f64()
        .or_else(|| {
            let limit = amount["limit"].as_f64().filter(|limit| *limit > 0.0)?;
            Some(amount["used"].as_f64()? / limit)
        })
        .or_else(|| match amount["unit"].as_str() { Some("percent") => amount["used"].as_f64().map(|used| used / 100.0), _ => None })
        .or_else(|| amount["remainingFraction"].as_f64().map(|remaining| (1.0 - remaining).max(0.0)))
        .map(|fraction| fraction as f32)
        .filter(|fraction| fraction.is_finite() && *fraction >= 0.0)
}

fn provider_name(id: &str) -> String {
    let known = match id { "anthropic" => "Anthropic", "openai-codex" => "OpenAI Codex", "openai" => "OpenAI", "google" => "Google", "gemini" => "Gemini", _ => "" };
    if known.is_empty() { capitalized(id) } else { known.into() }
}
async fn omp(program: PathBuf, args: Vec<String>, failure: &str) -> Result<String, String> {
    let mut command = omgui_util::exec::command(&program, &args, &[], None);
    // CLI diagnostics may include credentials from the request or provider response.
    track_tokio(&mut command, Owner::Job(format!("OMP {} {}", args[0], args[1]))).map_err(|_| failure.to_owned())?;
    omgui_util::exec::run_checked(command).await.map_err(|_| failure.to_owned())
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

/// Reaches this feature's state in [`App`](omgui_ui_core::app::App).
pub trait StateAccess {
    fn usage(&self) -> &State;
    fn usage_mut(&mut self) -> &mut State;
}

impl StateAccess for omgui_ui_core::app::App {
    fn usage(&self) -> &State { self.state() }
    fn usage_mut(&mut self) -> &mut State { self.state_mut() }
}

#[derive(Clone, Debug)]
pub enum Msg { Refresh, Loaded(Result<Usage, String>), Toggle(String), ToggleSidebar, ToggleProvider(String), Spend(ResetTarget), Spent(Result<(), String>), Close }

impl omgui_ui_core::app::FeatureMsg for Msg {
    fn update(self, app: &mut omgui_ui_core::app::App) -> iced::Task<omgui_ui_core::app::Message> { update(app, self) }
}

pub fn boot(app: &mut App) -> Task<Message> { refresh(app) }
pub fn subscription(_app: &App) -> Subscription<Message> { iced::time::every(REFRESH).map(|_| Message::from(Msg::Refresh)) }
pub fn refresh(app: &mut App) -> Task<Message> {
    app.usage_mut().loading = true;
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
    }, |r| Message::from(Msg::Loaded(r)))
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let s = app.usage_mut();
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
            return Task::perform(async move { omp(program, args, "Could not use a reset.").await.map(drop) }, |r| Message::from(Msg::Spent(r)));
        }
        Msg::Spent(result) => return { (s.spending, s.usage) = (None, result.err().map(Err).or(s.usage.take())); refresh(app) },
        Msg::Close => omgui_ui_core::shell::close_overlay(app),
    }
    Task::none()
}
pub fn sidebar(app: &App, open: Message) -> Element<'_, Message> {
    let heading = row![
        text_button("Usage", ButtonKind::Flat, Some(open.clone())),
        quota_chip("5-hour"),
        Space::new().width(Fill),
        text_button("Details", ButtonKind::Ghost, Some(open)),
    ].spacing(sp(Sp::Xs)).align_y(Alignment::Center);
    let s = app.usage();
    let body: Element<'_, Message> = match &s.usage {
        None => label("Reading usage…", T::Caption, Tone::Muted).into(),
        Some(Err(_)) => label("Usage unavailable", T::Caption, Tone::Muted).into(),
        Some(Ok(usage)) if usage.providers.is_empty() => label("No signed-in providers", T::Caption, Tone::Muted).into(),
        Some(Ok(usage)) => column(sidebar_providers(usage).into_iter().flatten().map(sidebar_provider)).spacing(sp(Sp::S)).into(),
    };
    column![heading, body].spacing(sp(Sp::S)).width(Fill).into()
}
fn quota_chip(text: &str) -> iced::widget::Container<'_, Message> {
    container(label(text, T::Caption, Tone::Muted).wrapping(text::Wrapping::None))
        .padding(pad_x(Sp::Xs))
        .clip(true)
        .style(style::fill(C::Raised, tokens().radius(RadiusRole::Pill)))
}
fn sidebar_provider(summary: FiveHour<'_>) -> Element<'_, Message> {
    let mut name = row![label(summary.provider.name.as_str(), T::Label, Tone::Normal)].spacing(sp(Sp::Xs)).align_y(Alignment::Center);
    if summary.provider.accounts.len() > 1 {
        if let Some(quota) = summary.quota {
            let account = quota_chip(&quota.account.label).max_width(width(LayoutRole::LabelColumn) / 2.0);
            name = name.push(tip(account, quota.account.label.as_str(), tooltip::Position::Bottom));
        }
    }
    let Some(quota) = summary.quota else {
        return row![name.width(Fill), label("Not reported", T::Caption, Tone::Faint)].spacing(sp(Sp::Xs)).align_y(Alignment::Center).into();
    };
    let value = label(format!("{:.0}% used", f64::from(quota.fraction) * 100.0), T::Caption, warn(quota.fraction));
    let meter = tip(bar(quota.fraction), quota.limit.label.as_str(), tooltip::Position::Bottom);
    let scope = (summary.reported > 1).then(|| label("Highest reported", T::Caption, Tone::Muted));
    column![
        row![name.width(Fill), value].spacing(sp(Sp::Xs)).align_y(Alignment::Center),
        scope,
        meter,
    ].spacing(sp(Sp::Xs)).into()
}

/// The Usage tile: the page in a popup of the dialog width.
pub fn view(app: &App) -> Element<'_, Message> {
    container(page(app)).padding(sp(Sp::L)).style(style::container(Surface::Popup)).width(width(LayoutRole::DialogWidth)).max_height(width(LayoutRole::TallHeight)).into()
}

/// Usage for the active session and every signed-in provider, unframed.
pub fn page(app: &App) -> Element<'_, Message> {
    let (s, now) = (app.usage(), now_ms());
    let updated = match &s.usage { _ if s.loading => "Updating…".to_owned(), Some(Ok(usage)) if usage.generated_at > 0 => format!("Updated {}", ago(now, usage.generated_at)), _ => String::new() };
    let actions = [label(updated, T::Caption, Tone::Faint).into(), text_button("Refresh", ButtonKind::Ghost, Some(Message::from(Msg::Refresh))), icon_button(Icon::X, "Close", Some(Message::from(Msg::Close)))];
    let note = |t: &str| -> Element<'_, Message> { label(t.to_owned(), T::Body, Tone::Muted).into() };
    let mut body: Vec<Element<'_, Message>> = Vec::new();
    if let Some(session) = app.sessions().active() {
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
    column![section_header("Usage", actions), scrollable(body)].spacing(sp(Sp::M)).into()
}
fn warn(f: f32) -> Tone { if f >= 0.5 { Tone::Warn } else { Tone::Muted } }
fn provider<'a>(s: &'a State, p: &'a Provider, now: i64) -> Element<'a, Message> {
    let title = if p.accounts.iter().any(|a| matches!(a.source, AccountSource::UnlinkedReport | AccountSource::UnlinkedSignIn)) {
        format!("{} · accounts and unlinked entries", p.name)
    } else {
        match p.accounts.len() { 1 => format!("{} · 1 account", p.name), n => format!("{} · {n} accounts", p.name) }
    };
    collapsible(title, !s.collapsed.contains(&p.id), Message::from(Msg::Toggle(p.id.clone())), || {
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
        text_button(if busy { "Using…" } else { "Use a reset" }, ButtonKind::Secondary, (!busy).then(|| Message::from(Msg::Spend(target.clone()))))
    });
    let head = row![label(a.label.as_str(), T::Body, Tone::Normal).width(Fill), resets].push(spend);
    let status = match a.source {
        AccountSource::UnlinkedReport => Some("Unlinked quota report"),
        AccountSource::UnlinkedSignIn => Some("Unlinked sign-in"),
        AccountSource::Report | AccountSource::SignedIn => None,
    }.map(|text| label(text, T::Caption, Tone::Faint));
    let limits = a.limits.iter().map(|l| {
        let (used, tone) = l.fraction.map_or_else(|| ("Not reported".to_owned(), Tone::Faint), |f| (format!("{:.0}% used", f64::from(f) * 100.0), if f >= 1.0 { Tone::Danger } else { warn(f) }));
        let resets = l.resets_at.map(|at| label(format!("Resets in {}", until(at.saturating_sub(now))), T::Caption, Tone::Faint));
        let title = row![label(l.label.as_str(), T::Label, Tone::Normal).width(Fill), label(used, T::Label, tone)];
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
    fn sidebar_ranks_only_the_top_five_with_stable_numeric_ties() {
        let usage = parse(r#"{"reports": [
            {"provider": "unknown-first", "limits": []},
            {"provider": "zero", "limits": [{"window": {"id": "5h"}, "amount": {"usedFraction": 0}}]},
            {"provider": "tie-first", "limits": [{"window": {"id": "5h"}, "amount": {"usedFraction": 0.6}}]},
            {"provider": "tie-second", "limits": [{"window": {"id": "5h"}, "amount": {"usedFraction": 0.6}}]},
            {"provider": "highest", "limits": [{"window": {"id": "5h"}, "amount": {"usedFraction": 1.1}}]},
            {"provider": "fifth", "limits": [{"window": {"id": "5h"}, "amount": {"usedFraction": 0.2}}]},
            {"provider": "later-high", "limits": [{"window": {"id": "5h"}, "amount": {"usedFraction": 0.9}}]},
            {"provider": "unknown-last", "limits": [{"window": {"id": "7d"}, "amount": {"usedFraction": 1}}]}
        ]}"#).expect("parse");
        let ranked = sidebar_providers(&usage);
        let names: Vec<_> = ranked.iter().flatten().map(|entry| entry.provider.id.as_str()).collect();
        assert_eq!(names, ["highest", "later-high", "tie-first", "tie-second", "fifth"]);
        assert_eq!(usage.providers.len(), 8);
    }

    #[test]
    fn five_hour_quota_retains_its_account_and_model_window() {
        let usage = parse(r#"{"reports": [
            {"provider": "anthropic", "metadata": {"email": "weekly@example.com"}, "limits": [
                {"label": "5 Hour", "window": {"id": "7d"}, "amount": {"usedFraction": 0.99}},
                {"label": "Other", "window": {"id": "5H"}, "amount": {"usedFraction": 1}}]},
            {"provider": "anthropic", "metadata": {"email": "personal@example.com"}, "limits": [
                {"label": "5 Hour", "window": {"id": "5h"}, "amount": {"usedFraction": 0.4}}]},
            {"provider": "anthropic", "metadata": {"email": "work@example.com"}, "limits": [
                {"label": "Sonnet", "window": {"id": "5h"}, "amount": {"usedFraction": 0.7}},
                {"label": "All models", "window": {"id": "5h"}, "amount": {"usedFraction": 0.6}}]},
            {"provider": "anthropic", "metadata": {"email": "later-tie@example.com"}, "limits": [
                {"label": "Opus", "window": {"id": "5h"}, "amount": {"usedFraction": 0.7}}]}
        ]}"#).expect("parse");
        let selected = five_hour(&usage.providers[0]);
        let quota = selected.quota.expect("reported five-hour quota");
        assert_eq!((quota.account.label.as_str(), quota.limit.label.as_str(), quota.fraction), ("w•••@e•••.com", "Sonnet", 0.7));
        assert_eq!(selected.reported, 4);
    }

    #[test]
    fn unknown_fractions_remain_absent_and_sort_after_true_zero() {
        let usage = parse(r#"{"reports": [
            {"provider": "missing", "limits": [{"window": {"id": "5h"}, "amount": {}}]},
            {"provider": "invalid", "limits": [
                {"window": {"id": "5h"}, "amount": {"usedFraction": -0.1}},
                {"window": {"id": "5h"}, "amount": {"usedFraction": "NaN"}},
                {"window": {"id": "5h"}, "amount": {"usedFraction": 1e100}},
                {"window": {"id": "5h"}, "amount": {"usedFraction": null}}]},
            {"provider": "zero", "limits": [{"window": {"id": "5h"}, "amount": {"usedFraction": 0}}]},
            {"provider": "weekly-only", "limits": [{"window": {"id": "7d"}, "amount": {"usedFraction": 0.99}}]}
        ]}"#).expect("parse");
        let ranked = sidebar_providers(&usage);
        let rows: Vec<_> = ranked.iter().flatten().map(|entry| (entry.provider.id.as_str(), entry.quota.map(|quota| quota.fraction))).collect();
        assert_eq!(rows, [("zero", Some(0.0)), ("missing", None), ("invalid", None), ("weekly-only", None)]);
        assert!(ranked[4].is_none());
        assert!(usage.providers[1].accounts[0].limits.iter().all(|limit| limit.fraction.is_none()));
    }
}
