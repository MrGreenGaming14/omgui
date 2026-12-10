mod tree;

pub use tree::compact;
pub use omgui_models::usage::{Account, AccountSource, Limit, Provider, ResetTarget, Usage, parse};
use omgui_models::usage::{fetch_live, merge, redeem_reset};

use omgui_ui_session::sessions::StateAccess as _;
use std::collections::BTreeSet;
use std::time::Duration;
use iced::widget::{column, container, row, scrollable};
use iced::{Alignment, Element, Fill, Subscription, Task};
use omgui_util::time::{ago, now_ms};
use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::icons::Icon;
use omgui_ui_kit::style::{self, ButtonKind, Surface, Tone};
use omgui_ui_kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, sp, width};
use omgui_ui_kit::widgets::{card, collapsible, icon_button, label, meter as bar, section_header, text_button};

const REFRESH: Duration = Duration::from_secs(300);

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
        let (report, accounts) = tokio::join!(fetch_live(&program), backend.subscription_accounts());
        let mut usage = match report {
            Ok(usage) => usage,
            Err(error) if accounts.is_empty() => return Err(error),
            Err(error) => Usage { providers: Vec::new(), generated_at: 0, report_error: Some(error) },
        };
        merge(&mut usage, accounts);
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
            return Task::perform(async move { redeem_reset(&program, &target).await }, |r| Message::from(Msg::Spent(r)));
        }
        Msg::Spent(result) => return { (s.spending, s.usage) = (None, result.err().map(Err).or(s.usage.take())); refresh(app) },
        Msg::Close => omgui_ui_core::shell::close_overlay(app),
    }
    Task::none()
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
mod tests;
