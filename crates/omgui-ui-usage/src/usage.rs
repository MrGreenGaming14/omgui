use omgui_ui_session::sessions::StateAccess as _;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;
use iced::widget::{column, container, row, scrollable};
use iced::{Alignment, Element, Fill, Subscription, Task};
use omgui_util::time::{ago, now_ms};
use omgui_util::workload::{Owner, track_tokio};
use serde_json::Value;
use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::icons::Icon;
use omgui_ui_kit::text::capitalized;
use omgui_ui_kit::style::{self, ButtonKind, Surface, Tone};
use omgui_ui_kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, sp, width};
use omgui_ui_kit::widgets::{card, collapsible, icon_button, label, meter as bar, section_header, text_button};

#[derive(Clone, Debug, PartialEq)]
pub struct UsageMeter {
    pub fraction: f32,
    pub label: String,
}

const REFRESH: Duration = Duration::from_secs(300);
#[derive(Clone, Debug)]
pub struct Limit { label: String, window: String, fraction: Option<f32>, resets_at: Option<i64> }
#[derive(Clone, Debug)]
pub struct Account { label: String, reset_target: Option<String>, limits: Vec<Limit>, resets: (u64, u64) }
#[derive(Clone, Debug)]
pub struct Provider { id: String, name: String, accounts: Vec<Account>, capacity: Option<String> }
#[derive(Clone, Debug)]
pub struct Usage { generated_at: i64, providers: Vec<Provider> }
fn fractions<'a>(accounts: impl Iterator<Item = &'a Account>) -> impl Iterator<Item = (f32, &'a Limit)> {
    accounts.flat_map(|a| a.limits.iter().filter_map(|l| l.fraction.map(|f| (f, l))))
}
pub fn parse(json: &str) -> Result<Usage, String> {
    let root: Value = serde_json::from_str(json).map_err(|error| format!("omp usage printed invalid JSON: {error}"))?;
    let mut providers: Vec<Provider> = Vec::new();
    for report in root["reports"].as_array().into_iter().flatten() {
        let id = report["provider"].as_str().unwrap_or("unknown").to_owned();
        let meta = &report["metadata"];
        let label = ["orgName", "email", "accountId"].iter().find_map(|key| meta[*key].as_str().filter(|v| !v.is_empty())).unwrap_or("Account").to_owned();
        let reset_target = meta["credentialId"].as_str().map(|credential| format!("{id}/{credential}"));
        let limits = report["limits"].as_array().into_iter().flatten().map(|l| {
            Limit { label: l["label"].as_str().unwrap_or("Limit").into(), window: l["window"]["id"].as_str().unwrap_or("").into(), fraction: l["amount"]["usedFraction"].as_f64().map(|f| f as f32), resets_at: l["window"]["resetsAt"].as_i64() }
        });
        let credits = &report["resetCredits"];
        let account = Account { label, reset_target, limits: limits.collect(), resets: (credits["availableCount"].as_u64().unwrap_or(0), credits["redeemableCount"].as_u64().unwrap_or(0)) };
        match providers.iter_mut().find(|p| p.id == id) { Some(p) => p.accounts.push(account), None => providers.push(Provider { name: provider_name(&id), id, accounts: vec![account], capacity: None }) }
    }
    for p in &mut providers {
        let Some(windows) = root["capacity"].get(&p.id).and_then(Value::as_array) else { continue };
        let parts: Vec<String> = windows.iter().map(|w| {
            let meter = w["meter"].as_str().map(|m| format!(" {m}")).unwrap_or_default();
            let used = w["usedAccounts"].as_f64().unwrap_or(0.0) / w["accounts"].as_f64().unwrap_or(1.0).max(1.0);
            format!("{}{meter} {:.0}% used", w["window"].as_str().unwrap_or(""), used * 100.0)
        }).collect();
        p.capacity = (!parts.is_empty()).then(|| parts.join(" · "));
    }
    Ok(Usage { generated_at: root["generatedAt"].as_i64().unwrap_or_default(), providers })
}
fn provider_name(id: &str) -> String {
    let known = match id { "anthropic" => "Anthropic", "openai-codex" => "OpenAI Codex", "openai" => "OpenAI", "google" | "gemini" => "Google", _ => "" };
    if known.is_empty() { capitalized(id) } else { known.into() }
}
async fn omp(program: PathBuf, args: Vec<String>) -> Result<String, String> {
    let what = args[..2].join(" ");
    let mut command = omgui_util::exec::command(&program, &args, &[], None);
    track_tokio(&mut command, Owner::Job(format!("OMP {what}"))).map_err(|error| format!("omp {what} failed: {error}"))?;
    omgui_util::exec::run_checked(command).await.map_err(|error| format!("omp {what} failed: {error}"))
}
fn until(ms: i64) -> String {
    let m = (ms / 60_000).max(0);
    match (m / 1440, (m / 60) % 24) { (0, 0) => format!("{}m", m % 60), (0, h) => format!("{h}h {}m", m % 60), (d, h) => format!("{d}d {h}h") }
}

#[derive(Default)]
pub struct State { usage: Option<Result<Usage, String>>, loading: bool, open: BTreeSet<String>, spending: Option<String> }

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
pub enum Msg { Refresh, Loaded(Result<Usage, String>), Toggle(String), Spend(String), Spent(Result<(), String>), Close }

impl omgui_ui_core::app::FeatureMsg for Msg {
    fn update(self, app: &mut omgui_ui_core::app::App) -> iced::Task<omgui_ui_core::app::Message> { update(app, self) }
}

pub fn boot(app: &mut App) -> Task<Message> { refresh(app) }
pub fn subscription(_app: &App) -> Subscription<Message> { iced::time::every(REFRESH).map(|_| Message::from(Msg::Refresh)) }
pub fn refresh(app: &mut App) -> Task<Message> {
    app.usage_mut().loading = true;
    let program = app.services.harnesses.program(omgui_harness::omp::HARNESS);
    Task::perform(async move { parse(&omp(program, vec!["usage".into(), "--json".into()]).await?) }, |r| Message::from(Msg::Loaded(r)))
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let s = app.usage_mut();
    match msg {
        Msg::Refresh => return refresh(app),
        Msg::Loaded(result) => (s.loading, s.usage) = (false, Some(result)),
        Msg::Toggle(id) => if !s.open.remove(&id) { s.open.insert(id); },
        Msg::Spend(target) => {
            s.spending = Some(target.clone());
            let program = app.services.harnesses.program(omgui_harness::omp::HARNESS);
            let args = vec!["usage".into(), "reset".into(), target];
            return Task::perform(async move { omp(program, args).await.map(drop) }, |r| Message::from(Msg::Spent(r)));
        }
        Msg::Spent(result) => return { (s.spending, s.usage) = (None, result.err().map(Err).or(s.usage.take())); refresh(app) },
        Msg::Close => omgui_ui_core::shell::close_overlay(app),
    }
    Task::none()
}
pub fn meter(app: &App) -> Option<UsageMeter> {
    let usage = app.usage().usage.as_ref()?.as_ref().ok()?;
    fractions(usage.providers.iter().flat_map(|p| &p.accounts)).max_by(|a, b| a.0.total_cmp(&b.0)).map(|(fraction, l)| UsageMeter { fraction, label: l.window.clone() })
}

/// The Usage tile: the page in a popup of the dialog width.
pub fn view(app: &App) -> Element<'_, Message> {
    container(page(app)).padding(sp(Sp::L)).style(style::container(Surface::Popup)).width(width(LayoutRole::DialogWidth)).max_height(width(LayoutRole::TallHeight)).into()
}

/// Usage for the active session and every signed-in provider, unframed.
pub fn page(app: &App) -> Element<'_, Message> {
    let (s, now) = (&app.usage(), now_ms());
    let updated = match &s.usage { _ if s.loading => "Updating…".to_owned(), Some(Ok(usage)) => format!("Updated {}", ago(now, usage.generated_at)), _ => String::new() };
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
        None => body.push(note("Reading usage from omp…")),
        Some(Err(error)) => body.push(note(error.as_str())),
        Some(Ok(usage)) if usage.providers.is_empty() => body.push(note("No signed-in providers report usage.")),
        Some(Ok(usage)) => body.extend(usage.providers.iter().map(|p| provider(s, p, now))),
    }
    let body = column(body).spacing(sp(Sp::M));
    column![section_header("Usage", actions), scrollable(body)].spacing(sp(Sp::M)).into()
}
fn warn(f: f32) -> Tone { if f >= 0.5 { Tone::Warn } else { Tone::Muted } }
fn provider<'a>(s: &'a State, p: &'a Provider, now: i64) -> Element<'a, Message> {
    let peak = fractions(p.accounts.iter()).map(|(f, _)| f).reduce(f32::max).unwrap_or(0.0);
    let title = match p.accounts.len() { 1 => format!("{} · 1 account", p.name), n => format!("{} · {n} accounts", p.name) };
    let summary = row![container(bar(peak)).width(width(LayoutRole::LabelColumn) / 2.0), label(format!("Highest {:.0}% used", peak * 100.0), T::Label, warn(peak))];
    let body = || {
        let capacity = p.capacity.as_deref().map(|c| label(c, T::Caption, Tone::Faint));
        column(p.accounts.iter().map(|a| account(s, a, now))).push(capacity).spacing(sp(Sp::S)).into()
    };
    let head = collapsible(title, s.open.contains(&p.id), Message::from(Msg::Toggle(p.id.clone())), body);
    column![summary.spacing(sp(Sp::S)).align_y(Alignment::Center), head].spacing(sp(Sp::Xs)).into()
}
fn account<'a>(s: &'a State, a: &'a Account, now: i64) -> Element<'a, Message> {
    let resets = match a.resets { (0, _) => "No saved resets".to_owned(), (1, 0) => "1 saved reset".to_owned(), (n, 0) => format!("{n} saved resets"), (n, usable) => format!("{n} saved resets, {usable} usable now") };
    let spend = a.reset_target.as_ref().filter(|_| a.resets.1 > 0).map(|target| {
        let busy = s.spending.as_deref() == Some(target.as_str());
        text_button(if busy { "Using…" } else { "Use a reset" }, ButtonKind::Secondary, (!busy).then(|| Message::from(Msg::Spend(target.clone()))))
    });
    let head = row![label(a.label.as_str(), T::Body, Tone::Normal).width(Fill), label(resets, T::Caption, Tone::Muted)].push(spend);
    let limits = a.limits.iter().map(|l| {
        let (used, tone) = l.fraction.map_or(("Not reported".to_owned(), Tone::Faint), |f| (format!("{:.0}% used", f * 100.0), warn(f)));
        let resets = l.resets_at.filter(|_| l.fraction.is_some()).map(|at| label(format!("Resets in {}", until(at - now)), T::Caption, Tone::Faint));
        let title = row![label(l.label.as_str(), T::Label, Tone::Normal).width(Fill), label(used, T::Label, tone)];
        column![title, bar(l.fraction.unwrap_or(0.0))].push(resets).spacing(sp(Sp::Xs)).into()
    });
    card(column![head.spacing(sp(Sp::S)).align_y(Alignment::Center)].extend(limits).spacing(sp(Sp::M))).width(Fill).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_accounts_by_provider_and_reads_limits() {
        let usage = parse(r#"{"generatedAt": 1000, "reports": [
            {"provider": "anthropic", "metadata": {"orgName": "Personal", "credentialId": "c1"}, "resetCredits": {"availableCount": 3, "redeemableCount": 1},
             "limits": [{"label": "5 Hour", "window": {"id": "5h"}, "amount": {"usedFraction": 0.03}}, {"label": "7 Day", "window": {"id": "7d"}, "amount": {"usedFraction": 0.51}}]},
            {"provider": "anthropic", "metadata": {"email": "work@example.com"}, "limits": [{"label": "7 Day", "window": {"id": "7d"}, "amount": {}}]},
            {"provider": "openai-codex", "metadata": {}, "limits": []}],
          "capacity": {"anthropic": [{"window": "7d", "accounts": 2, "usedAccounts": 0.7}]}}"#).expect("parse");
        let anthropic = &usage.providers[0];
        let accounts: Vec<_> = anthropic.accounts.iter().map(|a| (a.label.as_str(), a.reset_target.as_deref(), a.resets, a.limits.last().unwrap().fraction)).collect();
        assert_eq!(accounts, [("Personal", Some("anthropic/c1"), (3, 1), Some(0.51)), ("work@example.com", None, (0, 0), None)]);
        assert_eq!((usage.providers[1].name.as_str(), anthropic.capacity.as_deref()), ("OpenAI Codex", Some("7d 35% used")));
        let tightest = fractions(usage.providers.iter().flat_map(|p| &p.accounts)).max_by(|a, b| a.0.total_cmp(&b.0)).map(|(f, l)| (f, l.window.as_str()));
        assert_eq!(tightest, Some((0.51, "7d")), "the meter takes the tightest limit");
        for (ms, want) in [(35 * 60_000, "35m"), (275 * 60_000, "4h 35m"), (60 * 60 * 60_000, "2d 12h")] { assert_eq!(until(ms), want) }
    }
}
