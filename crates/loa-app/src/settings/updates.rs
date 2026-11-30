//! The Updates screen, drawn from the updater's overview: each product's versions and feed, staged versions, gate
//! reports with the held-update choices, rollback, app signatures and the peers that are behind.

use crate::areas::updater::Message;
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{SpaceRole, TextRole, sp};
use crate::kit::widgets::{badge, label};
use crate::settings::{action, dot, labeled, scroll, section};
use iced::widget::{Column, Space, button, column, container, row};
use iced::{Alignment, Element, Fill};
use loa_settings::updates::{GateReport, HoldChoice, InstalledStatus, Overview, PeerStanding, ProductKind, ProductStatus, SignatureStatus, Standing, Verdict};
use std::collections::BTreeMap;

/// Detail lines shown per gate check before the rest is folded.
const DETAIL_LINES: usize = 12;
/// Release note lines shown before the rest is folded.
const NOTE_LINES: usize = 16;

/// A status line in its tone when the rule holds for a product, given whether a turn runs.
type Rule = (Tone, fn(&ProductStatus, bool) -> Option<String>);

/// A product's status line: the first rule with a line wins.
const STATUS_RULES: &[Rule] = &[
    (Tone::Warn, |p, _| p.restart_required.then(|| format!("Installed{}; restart the app to use it", p.active.as_ref().map_or_else(String::new, |a| format!(" {}", a.current))))),
    (Tone::Danger, |p, _| p.held.as_ref().map(|h| match h.report.harmful().count() { 1 => format!("{} held: 1 harmful check. Update anyway, pin or wait.", h.version), n => format!("{} held: {n} harmful checks. Update anyway, pin or wait.", h.version) })),
    (Tone::Ok, |p, running| p.pending_swap.as_ref().filter(|_| running).map(|v| format!("Checks passed; {v} swaps in when the running turn ends"))),
    (Tone::Ok, |p, _| p.pending_swap.as_ref().map(|v| format!("Checks passed; ready to swap to {v}"))),
    (Tone::Muted, |p, _| (p.current.is_none() && p.installed == InstalledStatus::Unknown).then(|| "Looking for the installed version…".to_owned())),
    (Tone::Muted, |p, _| p.current.is_none().then(|| p.newest.as_ref().map_or_else(|| "Not installed".to_owned(), |n| format!("Not installed; latest is {n}")))),
    (Tone::Warn, |p, _| p.offer.as_ref().filter(|o| p.staged.contains(&o.version)).map(|o| format!("{} downloaded; run the gate checks", o.version))),
    (Tone::Warn, |p, _| p.offer.as_ref().map(|o| format!("Update available: {}", o.version))),
    (Tone::Muted, |p, _| p.pin.as_ref().map(|v| format!("Pinned to {v}"))),
    (Tone::Muted, |p, _| p.waiting_past.as_ref().map(|v| format!("Waiting for a version after {v}"))),
    (Tone::Muted, |p, _| p.last_check_unix.is_none().then(|| "Not checked yet".to_owned())),
    (Tone::Ok, |_, _| Some("Up to date".to_owned())),
];

/// The status line of `p` and its tone.
fn status(p: &ProductStatus, turn_running: bool) -> (Tone, String) {
    STATUS_RULES.iter().find_map(|(tone, rule)| rule(p, turn_running).map(|line| (*tone, line))).expect("the last rule always matches")
}

/// Operations which keep the product busy until they finish.
#[derive(Clone, Copy, Debug)]
pub enum Step { Check, Stage, Gate, Verify, Swap, Rollback }

impl Step {
    fn label(self) -> &'static str {
        match self {
            Self::Check => "Checking feed…",
            Self::Stage => "Downloading…",
            Self::Gate => "Running gate checks…",
            Self::Verify => "Checking signature…",
            Self::Swap | Self::Rollback => "Swapping…",
        }
    }
}

/// What the Updates screen shows, and the steps running.
#[derive(Default)]
pub struct Screen {
    pub overview: Option<Overview>,
    pub peers: Vec<PeerStanding>,
    pub turn_running: bool,
    pub now_unix: u64,
    /// The product whose details are open.
    pub selected: Option<String>,
    pub busy: BTreeMap<String, Step>,
}

impl Screen {
    fn products(&self) -> &[ProductStatus] { self.overview.as_ref().map_or(&[][..], |o| o.products.as_slice()) }

    pub fn idle(&self) -> impl Iterator<Item = &str> {
        self.products().iter().filter(|p| !self.busy.contains_key(&p.id)).map(|p| p.id.as_str())
    }

    pub fn view(&self) -> Element<'_, Message> {
        let check_all = self.idle().next().is_some().then_some(Message::CheckAll);
        let head = row![label("Updates", TextRole::Body, Tone::Normal), Space::new().width(Fill), action("Check all", ButtonKind::Ghost, check_all)].align_y(Alignment::Center);
        let intro = label("Updates install side by side, pass the gate checks, and swap in between sessions. The previous version stays for rollback.", TextRole::Label, Tone::Muted);
        let products = Column::with_children(self.products().iter().map(|p| self.product(p))).spacing(sp(SpaceRole::S));
        let limit = self.overview.as_ref().and_then(|o| o.github_rate_limit).map(|l| label(format!("GitHub API: {} requests left this hour", l.remaining), TextRole::Caption, Tone::Muted));
        scroll(column![head, intro, section("Products", products), limit, section("Peers", self.peers_view())].spacing(sp(SpaceRole::L)))
    }

    fn product<'a>(&'a self, p: &'a ProductStatus) -> Element<'a, Message> {
        let open = self.selected.as_deref() == Some(p.id.as_str());
        let (tone, line) = status(p, self.turn_running);
        let kind = match p.kind { ProductKind::App => "app", ProductKind::Omp => "omp", ProductKind::Harness(_) => "harness" };
        let name = row![tinted(if open { Icon::ChevronDown } else { Icon::ChevronRight }, TextRole::Caption, Tone::Muted), label(p.label.as_str(), TextRole::Body, Tone::Normal), badge(kind, Tone::Muted)];
        let name = button(name.spacing(sp(SpaceRole::S)).align_y(Alignment::Center)).padding(sp(SpaceRole::Xs)).style(style::button(ButtonKind::Flat)).on_press(Message::Toggle(p.id.clone()));
        let versions = match (&p.current, &p.offer) {
            (Some(current), Some(offer)) => format!("{current} → {}", offer.version),
            (Some(current), None) => current.to_string(),
            (None, _) => "not installed".to_owned(),
        };
        let top = row![name, label(versions, TextRole::Mono, Tone::Normal), Space::new().width(Fill), self.actions(p)].spacing(sp(SpaceRole::M)).align_y(Alignment::Center);
        let line = row![dot(tone), label(line, TextRole::Label, tone)].spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
        let error = p.error.as_ref().map(|e| crate::settings::errors([e.clone()]));
        let details = open.then(|| column![iced::widget::rule::horizontal(1).style(style::rule), self.details(p)].spacing(sp(SpaceRole::S)));
        container(column![top, line, error, details].spacing(sp(SpaceRole::S))).padding(sp(SpaceRole::S)).width(Fill).style(style::container(Surface::Card)).into()
    }

    fn actions<'a>(&'a self, p: &'a ProductStatus) -> Element<'a, Message> {
        if let Some(step) = self.busy.get(&p.id) {
            return label(step.label(), TextRole::Caption, Tone::Muted).into();
        }
        let id = || p.id.clone();
        let run = |step| Some(Message::Run(id(), step));
        let choose = |c| Some(Message::Choose(id(), c));
        let mut actions = row![].spacing(sp(SpaceRole::Xs)).align_y(Alignment::Center);
        let offer = p.offer.as_ref().map(|o| &o.version);
        let staged_offer = offer.filter(|v| p.staged.contains(v));
        if let Some(held) = &p.held {
            actions = actions.push(action(format!("Update anyway to {}", held.version), ButtonKind::Danger, choose(HoldChoice::UpdateAnyway)));
            actions = actions.push(p.current.as_ref().map(|c| action(format!("Pin {c}"), ButtonKind::Ghost, choose(HoldChoice::PinCurrent))));
            actions = actions.push(action("Wait", ButtonKind::Ghost, choose(HoldChoice::Wait)));
        } else if let Some(pending) = &p.pending_swap {
            actions = actions.push(action(format!("Swap to {pending}"), ButtonKind::Primary, run(Step::Swap)));
        } else if let Some(offer) = offer.filter(|_| p.current.is_some()) {
            if staged_offer.is_none() {
                actions = actions.push(action(format!("Download {offer}"), ButtonKind::Primary, run(Step::Stage)));
            } else if p.report.as_ref().is_none_or(|r| &r.to != offer) {
                actions = actions.push(action("Run gate checks", ButtonKind::Primary, run(Step::Gate)));
            }
        }
        actions = actions.push((p.kind == ProductKind::App && staged_offer.is_some()).then(|| action("Verify signature", ButtonKind::Ghost, run(Step::Verify))));
        actions = actions.push(p.active.as_ref().and_then(|a| a.previous.as_ref()).map(|v| action(format!("Roll back to {v}"), ButtonKind::Ghost, run(Step::Rollback))));
        actions = actions.push((p.pin.is_some() || p.waiting_past.is_some()).then(|| action("Unpin", ButtonKind::Ghost, Some(Message::Unpin(id())))));
        actions.push(action("Check", ButtonKind::Ghost, run(Step::Check))).into()
    }

    fn details<'a>(&'a self, p: &'a ProductStatus) -> Element<'a, Message> {
        let checked = p.last_check_unix.map_or_else(|| "not checked yet".to_owned(), |at| format!("checked {}", loa_util::time::ago(self.now_unix as i64 * 1000, at as i64 * 1000)));
        let in_use = match &p.installed {
            InstalledStatus::Unknown => "not looked for yet".to_owned(),
            InstalledStatus::Running => "this app".to_owned(),
            InstalledStatus::Managed(path) => format!("{} (installed by the updater)", path.display()),
            InstalledStatus::System(path) => path.display().to_string(),
            InstalledStatus::Missing(reason) => format!("not installed: {reason}"),
        };
        let signature = match &p.signature {
            None => "not checked (download the update first)".to_owned(),
            Some(SignatureStatus::Verified) => "verified with a trusted key".to_owned(),
            Some(SignatureStatus::Unsigned) => "unsigned: it will not be swapped in".to_owned(),
            Some(SignatureStatus::NoTrustedKeys) => "no trusted release key configured: updates cannot be verified".to_owned(),
            Some(SignatureStatus::Rejected(reason)) => reason.clone(),
        };
        let staged = if p.staged.is_empty() { "none".to_owned() } else { p.staged.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ") };
        let facts = [
            Some(("Feed", format!("{} · {checked}", p.source))),
            p.newest.as_ref().map(|n| ("Newest release", n.to_string())),
            Some(("In use", in_use)),
            p.active.as_ref().map(|a| ("Active", format!("{} (rollback to {})", a.current, a.previous.as_ref().map_or_else(|| "none".to_owned(), ToString::to_string)))),
            Some(("Staged", staged)),
            p.pin.as_ref().map(|v| ("Pinned", v.to_string())),
            p.waiting_past.as_ref().map(|v| ("Waiting", format!("skipping {v} and older"))),
            (p.kind == ProductKind::App).then_some(("Signature", signature)),
        ];
        let facts = Column::with_children(facts.into_iter().flatten().map(|(name, value)| labeled(name, label(value, TextRole::Caption, Tone::Normal)))).spacing(sp(SpaceRole::Xs));
        let report = p.report.as_ref().map_or_else(|| label("No gate report yet.", TextRole::Caption, Tone::Muted).into(), report);
        let notes = (!p.changelog.trim().is_empty()).then(|| folded(Some("Release notes"), p.changelog.lines(), NOTE_LINES, " lines"));
        column![facts, report, notes].spacing(sp(SpaceRole::M)).into()
    }

    fn peers_view(&self) -> Element<'_, Message> {
        if self.peers.is_empty() {
            return label("No peers yet.", TextRole::Label, Tone::Muted).into();
        }
        let summary = match self.peers.iter().filter(|p| matches!(p.standing, Standing::Behind { .. })).count() {
            0 => "No peer is behind.".to_owned(),
            1 => "1 peer is behind.".to_owned(),
            n => format!("{n} peers are behind."),
        };
        let rows = self.peers.iter().map(|p| {
            let (tone, standing) = standing(p);
            let name = p.name.clone().unwrap_or_else(|| crate::kit::text::truncate_trailing(&p.node, 13));
            let shared = p.protocols.iter().map(|s| s.shared.map_or_else(|| format!("{} none", s.family), |v| format!("{} {v}", s.family))).collect::<Vec<_>>().join(" · ");
            let version = p.app_version.as_ref().map_or_else(|| "unknown".to_owned(), ToString::to_string);
            row![dot(tone), label(name, TextRole::Label, Tone::Normal), label(version, TextRole::Mono, Tone::Normal), label(standing, TextRole::Label, tone), label(shared, TextRole::Caption, Tone::Muted)].spacing(sp(SpaceRole::M)).align_y(Alignment::Center).into()
        });
        column![label(summary, TextRole::Label, Tone::Muted)].extend(rows).spacing(sp(SpaceRole::S)).into()
    }
}

/// An optional heading over the first `shown` of `lines`, then how many more there are.
fn folded<'a>(head: Option<&'a str>, lines: impl Iterator<Item = &'a str> + Clone, shown: usize, unit: &str) -> Element<'a, Message> {
    let total = lines.clone().count();
    let more = (total > shown).then(|| label(format!("… {} more{unit}", total - shown), TextRole::Caption, Tone::Muted));
    let head = head.map(|h| label(h, TextRole::Label, Tone::Normal));
    column![head].extend(lines.take(shown).map(|l| label(l, TextRole::Caption, Tone::Muted).into())).push(more).spacing(sp(SpaceRole::Xs)).into()
}

fn report(r: &GateReport) -> Element<'_, Message> {
    let (tone, verdict) = match (r.checks.len(), r.harmful().count()) {
        (0, _) => (Tone::Ok, "No gate checks apply; the signature is checked at swap.".to_owned()),
        (n, 0) => (Tone::Ok, format!("All {n} checks passed.")),
        (n, h) => (Tone::Danger, format!("{h} of {n} checks found something harmful.")),
    };
    let head = row![label(format!("Gate report {} → {}", r.from, r.to), TextRole::Label, Tone::Normal), label(verdict, TextRole::Label, tone)].spacing(sp(SpaceRole::M));
    let checks = r.checks.iter().map(|c| {
        let (icon, tone, verdict) = if c.verdict == Verdict::Pass { (Icon::Check, Tone::Ok, "pass") } else { (Icon::TriangleAlert, Tone::Danger, "harmful") };
        let title = row![tinted(icon, TextRole::Caption, tone), label(c.check.label(), TextRole::Caption, Tone::Normal), label(verdict, TextRole::Caption, tone)].spacing(sp(SpaceRole::Xs)).align_y(Alignment::Center);
        let details = (!c.details.is_empty()).then(|| container(folded(None, c.details.iter().map(String::as_str), DETAIL_LINES, "")).padding(iced::Padding::ZERO.left(sp(SpaceRole::L))));
        column![title, details].into()
    });
    column![head].extend(checks).spacing(sp(SpaceRole::S)).into()
}

/// A peer's standing: it can't talk without a shared protocol, else its version against this app.
fn standing(p: &PeerStanding) -> (Tone, String) {
    if !p.can_talk {
        return (Tone::Danger, "can't talk: no shared protocol".to_owned());
    }
    match p.standing {
        Standing::Current => (Tone::Ok, "current".to_owned()),
        Standing::Ahead => (Tone::Muted, "ahead of this app".to_owned()),
        Standing::Unknown => (Tone::Muted, "version unknown".to_owned()),
        Standing::Behind { majors, minors, patches } => {
            let (n, one, many) = if majors > 0 { (majors, "major", "majors") } else if minors > 0 { (minors, "minor", "minors") } else { (patches, "patch", "patches") };
            (Tone::Warn, match n { 0 => "behind (prerelease)".to_owned(), 1 => format!("behind by 1 {one}"), n => format!("behind by {n} {many}") })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loa_settings::updates::{Active, CheckResult, GateCheck, HeldUpdate, Release};
    use semver::Version;

    fn v(s: &str) -> Version { Version::parse(s).unwrap() }

    fn product(kind: ProductKind, current: Option<&str>) -> ProductStatus {
        ProductStatus {
            id: "p".into(), label: "p".into(), kind, source: "GitHub can1357/oh-my-pi".into(), current: current.map(v), installed: InstalledStatus::Running, offer: None, newest: None,
            changelog: String::new(), last_check_unix: Some(100), staged: Vec::new(), active: None, report: None, held: None, pending_swap: None, pin: None, waiting_past: None,
            signature: None, restart_required: false, error: None,
        }
    }

    #[test]
    fn status_lines_follow_the_first_matching_rule() {
        let report = GateReport { product: "omp".into(), from: v("19.0.0"), to: v("19.1.0"), checks: vec![CheckResult::harmful(GateCheck::ToolSchemas, vec![]), CheckResult::harmful(GateCheck::ContractTests, vec![])] };
        let release = |s: &str| Release { product: "p".into(), version: v(s), notes: String::new(), published_at: None, artifact: None };
        let mut held = product(ProductKind::Omp, Some("19.0.0"));
        held.held = Some(HeldUpdate { version: v("19.1.0"), report, held_at_unix: 0 });
        let mut pending = product(ProductKind::App, Some("0.1.0"));
        pending.pending_swap = Some(v("0.2.0"));
        let mut missing = product(ProductKind::Harness("claude".into()), None);
        (missing.installed, missing.newest) = (InstalledStatus::Missing("not on PATH".into()), Some(v("2.0.14")));
        let mut staged = product(ProductKind::Omp, Some("2.0.0"));
        (staged.offer, staged.staged) = (Some(release("2.0.14")), vec![v("2.0.14")]);
        let mut restart = staged.clone();
        (restart.restart_required, restart.active) = (true, Some(Active { current: v("2.0.14"), previous: None }));
        let mut unchecked = product(ProductKind::Omp, Some("1.0.0"));
        unchecked.last_check_unix = None;
        let cases = [
            (&held, false, Tone::Danger, "19.1.0 held: 2 harmful checks. Update anyway, pin or wait."),
            (&pending, false, Tone::Ok, "Checks passed; ready to swap to 0.2.0"),
            (&pending, true, Tone::Ok, "Checks passed; 0.2.0 swaps in when the running turn ends"),
            (&missing, false, Tone::Muted, "Not installed; latest is 2.0.14"),
            (&staged, false, Tone::Warn, "2.0.14 downloaded; run the gate checks"),
            (&restart, false, Tone::Warn, "Installed 2.0.14; restart the app to use it"),
            (&unchecked, false, Tone::Muted, "Not checked yet"),
            (&product(ProductKind::Omp, Some("1.0.0")), false, Tone::Ok, "Up to date"),
        ];
        for (p, running, tone, line) in cases {
            assert_eq!(status(p, running), (tone, line.to_owned()));
        }
        let peer = PeerStanding { node: "n".into(), name: None, app_version: None, standing: Standing::Behind { majors: 0, minors: 1, patches: 0 }, protocols: Vec::new(), can_talk: true };
        assert_eq!(standing(&peer), (Tone::Warn, "behind by 1 minor".to_owned()));
    }
}
