//! Sign in: every provider of every harness with its authentication state, the login flow as a
//! reducer over [`LoginUpdate`]s, and signing out by removing one picked stored sign in.

use crate::settings::{action, dot, field, section};
use iced::widget::{column, row};
use iced::{Alignment, Element, Fill};
use crate::kit::style::{ButtonKind, Tone};
use crate::kit::theme::{SpaceRole, TextRole, sp};
use crate::kit::widgets::{label, mono_block};
use loa_settings::models::login::{Auth, Credential, LoginUpdate, ProviderEntry, ProviderKey};
use loa_util::error::Result;
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    /// `Input` is text typed into a running login's prompt; [`State::update`] returns a submitted answer as `Input` too.
    SignIn(ProviderKey), Cancel(ProviderKey), Input(ProviderKey, String), Submit(ProviderKey),
    /// `Dismiss` returns a finished row to idle; `SignOut` lists a signed in row's stored sign ins to pick one to remove.
    Dismiss(ProviderKey), SignOut(ProviderKey), Remove(ProviderKey, Option<i64>), CancelSignOut(ProviderKey),
    OpenUrl(String), CopyUrl(String),
}

/// What a row shows about its login.
#[derive(Clone, Debug, PartialEq, Eq)]
enum LoginState {
    Idle,
    Starting { progress: Option<String> },
    /// The URL is shown; `copy_url` is the launch URL when the harness sent one.
    Browser { url: String, copy_url: String, instructions: Option<String>, progress: Option<String>, prompt: Option<LoginPrompt> },
    Succeeded { account: Option<String> },
    Failed { message: String },
    Cancelled,
}

impl LoginState {
    fn is_running(&self) -> bool { matches!(self, Self::Starting { .. } | Self::Browser { .. }) }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LoginPrompt { message: String, placeholder: Option<String>, input: String }

static IDLE: LoginState = LoginState::Idle;

#[derive(Clone, Debug, PartialEq, Eq)]
enum SignOut {
    Reading,
    Confirm(Vec<Credential>),
    Removing,
    /// The outcome, shown until dismissed.
    Done { message: String, tone: Tone },
}

impl SignOut {
    fn is_open(&self) -> bool { !matches!(self, Self::Done { .. }) }
}

/// The provider rows and the login and sign out state of each; a missing key is idle.
#[derive(Debug, Default)]
pub struct State { providers: Vec<ProviderEntry>, logins: HashMap<ProviderKey, LoginState>, sign_outs: HashMap<ProviderKey, SignOut> }

impl State {
    pub fn new(providers: Vec<ProviderEntry>) -> Self { Self { providers, ..Self::default() } }

    /// Replaces the rows; logins and sign outs of rows still present go on, except listed stored sign ins.
    pub fn set_providers(&mut self, providers: Vec<ProviderEntry>) {
        let present = |key: &ProviderKey| providers.iter().any(|e| &e.key == key);
        self.logins.retain(|key, _| present(key));
        self.sign_outs.retain(|key, sign_out| present(key) && !matches!(sign_out, SignOut::Confirm(_)));
        self.providers = providers;
    }

    fn login_state(&self, key: &ProviderKey) -> &LoginState { self.logins.get(key).unwrap_or(&IDLE) }
    fn sign_out_open(&self, key: &ProviderKey) -> bool { self.sign_outs.get(key).is_some_and(SignOut::is_open) }

    /// The stored sign ins a row's sign out read; ignored unless the row is reading them.
    pub fn credentials(&mut self, key: &ProviderKey, result: Result<Vec<Credential>>) {
        let Some(sign_out) = self.sign_outs.get_mut(key).filter(|s| **s == SignOut::Reading) else { return };
        *sign_out = match result {
            Ok(credentials) if credentials.is_empty() => SignOut::Done { message: "No stored sign in to remove".into(), tone: Tone::Muted },
            Ok(credentials) => SignOut::Confirm(credentials),
            Err(error) => SignOut::Done { message: format!("Can't read the stored sign ins: {error}"), tone: Tone::Danger },
        };
    }

    /// The outcome of a row's removal: what still signs the provider in, or why it failed.
    pub fn signed_out(&mut self, key: &ProviderKey, result: &Result<Option<String>>) {
        let Some(sign_out) = self.sign_outs.get_mut(key).filter(|s| **s == SignOut::Removing) else { return };
        *sign_out = match result {
            Ok(None) => SignOut::Done { message: "Sign in removed".into(), tone: Tone::Ok },
            Ok(Some(source)) => SignOut::Done { message: format!("Sign in removed; still signed in through {source}"), tone: Tone::Warn },
            Err(error) => SignOut::Done { message: format!("Sign out failed: {error}"), tone: Tone::Danger },
        };
    }

    /// Applies a running login's progress; rows without a running login ignore it.
    pub fn login_update(&mut self, key: &ProviderKey, update: LoginUpdate) {
        let Some(state) = self.logins.get_mut(key).filter(|s| s.is_running()) else { return };
        let (progress, prompt) = match state {
            LoginState::Starting { progress } => (progress, None),
            LoginState::Browser { progress, prompt, .. } => (progress, Some(prompt)),
            _ => unreachable!("a running login starts or waits in the browser"),
        };
        match update {
            LoginUpdate::Url { url, launch_url, instructions } => {
                let (progress, prompt) = (progress.take(), prompt.and_then(Option::take));
                *state = LoginState::Browser { copy_url: launch_url.unwrap_or_else(|| url.clone()), url, instructions, progress, prompt };
            }
            LoginUpdate::Progress(message) => *progress = Some(message),
            // The user cannot have a code before visiting the URL.
            LoginUpdate::Prompt { message, placeholder } => { if let Some(prompt) = prompt { *prompt = Some(LoginPrompt { message, placeholder, input: String::new() }); } }
            LoginUpdate::Succeeded { account } => {
                *state = LoginState::Succeeded { account: account.clone() };
                if let Some(entry) = self.providers.iter_mut().find(|e| &e.key == key && matches!(e.auth, Auth::Login { .. })) { entry.auth = Auth::Login { signed_in: true, account }; }
            }
            LoginUpdate::Failed(message) => *state = LoginState::Failed { message },
            LoginUpdate::Cancelled => *state = LoginState::Cancelled,
        }
    }

    /// Applies `m`; returns the message the app acts on.
    pub fn update(&mut self, m: Message) -> Option<Message> {
        match m {
            Message::SignIn(key) => {
                let login = self.providers.iter().any(|e| e.key == key && matches!(e.auth, Auth::Login { .. }));
                (login && !self.login_state(&key).is_running() && !self.sign_out_open(&key)).then(|| {
                    self.sign_outs.remove(&key);
                    self.logins.insert(key.clone(), LoginState::Starting { progress: None });
                    Message::SignIn(key)
                })
            }
            Message::Cancel(key) => self.login_state(&key).is_running().then(|| {
                self.logins.insert(key.clone(), LoginState::Cancelled);
                Message::Cancel(key)
            }),
            Message::Input(key, value) => {
                if let Some(LoginState::Browser { prompt: Some(p), .. }) = self.logins.get_mut(&key) { p.input = value; }
                None
            }
            Message::Submit(key) => {
                let Some(LoginState::Browser { prompt, .. }) = self.logins.get_mut(&key) else { return None };
                let text = prompt.take_if(|p| !p.input.trim().is_empty())?.input;
                Some(Message::Input(key, text))
            }
            Message::Dismiss(key) => {
                if !self.login_state(&key).is_running() { self.logins.remove(&key); }
                if !self.sign_out_open(&key) { self.sign_outs.remove(&key); }
                None
            }
            Message::SignOut(key) => {
                let signed_in = self.providers.iter().any(|e| e.key == key && matches!(e.auth, Auth::Login { signed_in: true, .. }));
                (signed_in && !self.login_state(&key).is_running() && !self.sign_out_open(&key)).then(|| {
                    self.logins.remove(&key);
                    self.sign_outs.insert(key.clone(), SignOut::Reading);
                    Message::SignOut(key)
                })
            }
            Message::Remove(key, credential) => {
                let listed = matches!(self.sign_outs.get(&key), Some(SignOut::Confirm(credentials)) if credentials.iter().any(|c| c.id == credential));
                listed.then(|| { self.sign_outs.insert(key.clone(), SignOut::Removing); Message::Remove(key, credential) })
            }
            Message::CancelSignOut(key) => {
                if matches!(self.sign_outs.get(&key), Some(SignOut::Reading | SignOut::Confirm(_))) { self.sign_outs.remove(&key); }
                None
            }
            // Only the URLs of a login at its browser step leave the screen.
            Message::OpenUrl(u) => self.logins.values().any(|l| matches!(l, LoginState::Browser { url, .. } if *url == u)).then_some(Message::OpenUrl(u)),
            Message::CopyUrl(u) => self.logins.values().any(|l| matches!(l, LoginState::Browser { copy_url, .. } if *copy_url == u)).then_some(Message::CopyUrl(u)),
        }
    }

    pub fn view(&self) -> Element<'_, Message> {
        let mut harnesses: Vec<&str> = self.providers.iter().map(|e| e.harness_name.as_str()).collect();
        harnesses.dedup();
        let groups = harnesses.into_iter().map(|h| section(h, column(self.providers.iter().filter(|e| e.harness_name == h).map(|e| self.row(e))).spacing(sp(SpaceRole::M))));
        let list = column(groups).spacing(sp(SpaceRole::L));
        crate::settings::scroll(if self.providers.is_empty() { column![label("No providers", TextRole::Label, Tone::Muted)] } else { list })
    }

    fn row<'a>(&'a self, entry: &'a ProviderEntry) -> Element<'a, Message> {
        let key = &entry.key;
        let login = self.login_state(key);
        let (on, status, detail) = match &entry.auth {
            Auth::Login { signed_in, account } => (*signed_in, account.as_ref().map_or_else(|| if *signed_in { "Signed in".to_owned() } else { "Not signed in".to_owned() }, |a| format!("Signed in as {a}")), None),
            Auth::ApiKey { configured_via, instructions } => (configured_via.is_some(), configured_via.as_ref().map_or_else(|| "Not configured".to_owned(), |s| format!("Configured via {s}")), Some(instructions)),
            Auth::Unavailable { reason } => (false, "Unavailable".to_owned(), Some(reason)),
        };
        let sign_in = match (&entry.auth, login) {
            (Auth::Login { .. }, LoginState::Failed { .. }) => Some("Retry"),
            (Auth::Login { .. }, LoginState::Succeeded { .. }) | (Auth::Login { signed_in: true, .. }, LoginState::Idle | LoginState::Cancelled) => Some("Sign in again"),
            (Auth::Login { .. }, LoginState::Idle | LoginState::Cancelled) => Some("Sign in"),
            _ => None,
        };
        let head = row![dot(if on { Tone::Ok } else { Tone::Faint }), label(&entry.name, TextRole::Body, Tone::Normal), label(status, TextRole::Caption, if on { Tone::Ok } else { Tone::Muted })];
        // Both wait while the row's sign out is open; only a signed in row signs out.
        let enabled = |m: Message, enabled: bool| (enabled && !self.sign_out_open(key)).then_some(m);
        let signed_in = matches!(entry.auth, Auth::Login { signed_in: true, .. });
        let head = head.push(sign_in.map(|s| action(s, ButtonKind::Secondary, enabled(Message::SignIn(key.clone()), true))));
        let head = head.push(sign_in.map(|_| action("Sign out", ButtonKind::Danger, enabled(Message::SignOut(key.clone()), signed_in))));
        let detail = detail.map(|d| label(d, TextRole::Caption, Tone::Muted));
        let sign_out = self.sign_outs.get(key).map(|s| sign_out_view(key, s));
        column![head.spacing(sp(SpaceRole::S)).align_y(Alignment::Center), detail, login_view(key, login), sign_out].spacing(sp(SpaceRole::Xs)).width(Fill).into()
    }
}

/// The login flow part of a row; nothing while idle.
fn login_view<'a>(key: &ProviderKey, login: &'a LoginState) -> Option<Element<'a, Message>> {
    let on = |m: fn(ProviderKey) -> Message| Some(m(key.clone()));
    let note = |s: String, tone| label(s, TextRole::Label, tone);
    let (lines, button) = match login {
        LoginState::Idle => return None,
        LoginState::Starting { progress } => (column![note("Waiting for the sign in URL…".into(), Tone::Muted)].push(progress.as_ref().map(|p| note(p.clone(), Tone::Muted))), action("Cancel", ButtonKind::Ghost, on(Message::Cancel))),
        LoginState::Browser { url, copy_url, instructions, progress, prompt } => {
            let open = row![action("Copy", ButtonKind::Ghost, Some(Message::CopyUrl(copy_url.clone()))), action("Open browser", ButtonKind::Primary, Some(Message::OpenUrl(url.clone())))];
            let prompt = prompt.as_ref().map(|p| {
                let submit = (!p.input.trim().is_empty()).then(|| Message::Submit(key.clone()));
                let input_key = key.clone();
                let input = field(p.placeholder.as_deref().unwrap_or(""), &p.input, move |v| Message::Input(input_key.clone(), v));
                column![note(p.message.clone(), Tone::Normal), row![input.on_submit_maybe(submit.clone()), action("Submit", ButtonKind::Primary, submit)].spacing(sp(SpaceRole::S))].spacing(sp(SpaceRole::Xs))
            });
            let lines = column![mono_block(url.as_str()), open.spacing(sp(SpaceRole::S))].push(instructions.as_ref().map(|i| note(i.clone(), Tone::Normal))).push(progress.as_ref().map(|p| note(p.clone(), Tone::Muted)));
            (lines.push(note("Waiting for sign in to finish in the browser…".into(), Tone::Muted)).push(prompt), action("Cancel", ButtonKind::Ghost, on(Message::Cancel)))
        }
        LoginState::Succeeded { account } => (column![note(account.as_ref().map_or_else(|| "Signed in".to_owned(), |a| format!("Signed in as {a}")), Tone::Ok)], action("Dismiss", ButtonKind::Ghost, on(Message::Dismiss))),
        LoginState::Failed { message } => (column![note(format!("Sign in failed: {message}"), Tone::Danger)], action("Dismiss", ButtonKind::Ghost, on(Message::Dismiss))),
        LoginState::Cancelled => (column![note("Sign in cancelled".into(), Tone::Muted)], action("Dismiss", ButtonKind::Ghost, on(Message::Dismiss))),
    };
    Some(lines.push(button).spacing(sp(SpaceRole::Xs)).into())
}

/// The sign out part of a row: the stored sign ins to pick from, its progress or its outcome.
fn sign_out_view<'a>(key: &ProviderKey, sign_out: &'a SignOut) -> Element<'a, Message> {
    let note = |s: &'a str, tone| label(s, TextRole::Label, tone);
    let cancel = || action("Cancel", ButtonKind::Ghost, Some(Message::CancelSignOut(key.clone())));
    let lines = match sign_out {
        SignOut::Reading => column![note("Reading the stored sign ins…", Tone::Muted), cancel()],
        SignOut::Confirm(credentials) => {
            let rows = credentials.iter().map(|c| {
                let about = column![label(c.label.as_str(), TextRole::Body, Tone::Normal), label(c.detail.as_str(), TextRole::Caption, Tone::Muted)].width(Fill);
                let remove = action("Remove", ButtonKind::Danger, Some(Message::Remove(key.clone(), c.id)));
                row![about].push(c.active.then(|| label("In use", TextRole::Caption, Tone::Ok))).push(remove).spacing(sp(SpaceRole::S)).align_y(Alignment::Center).into()
            });
            column![note("Remove which sign in?", Tone::Normal)].extend(rows).push(cancel())
        }
        SignOut::Removing => column![note("Signing out…", Tone::Muted)],
        SignOut::Done { message, tone } => column![note(message, *tone), action("Dismiss", ButtonKind::Ghost, Some(Message::Dismiss(key.clone())))],
    };
    lines.spacing(sp(SpaceRole::Xs)).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use loa_util::error::{Errc, Error};

    enum Step { M(Message), Update(LoginUpdate), Listed(Result<Vec<Credential>>), Removed(Result<Option<String>>) }

    fn key(harness: &str) -> ProviderKey { ProviderKey::new(harness, "anthropic") }
    fn row(harness: &str, signed_in: bool) -> ProviderEntry { ProviderEntry { key: key(harness), name: "anthropic".into(), harness_name: harness.into(), auth: Auth::Login { signed_in, account: None } } }
    fn url(launch: Option<&str>) -> LoginUpdate { LoginUpdate::Url { url: "https://auth.example".into(), launch_url: launch.map(Into::into), instructions: None } }

    #[test]
    fn logins_and_sign_outs_reduce_to_intents() {
        use Step::*;
        let omp = key("omp");
        let (start, out) = (|| M(Message::SignIn(key("omp"))), || M(Message::SignOut(key("omp"))));
        let listed = || Listed(Ok(vec![Credential { id: Some(7), label: "me".into(), detail: "OAuth".into(), active: true }]));
        let removed = Message::Remove(omp.clone(), Some(7));
        let cases: Vec<(Vec<Step>, Vec<Message>, &str)> = vec![
            (vec![start(), start()], vec![Message::SignIn(omp.clone())], "starting"),
            (vec![start(), Update(url(Some("http://localhost/go"))), M(Message::CopyUrl("http://localhost/go".into())), M(Message::OpenUrl("https://evil.example".into()))], vec![Message::SignIn(omp.clone()), Message::CopyUrl("http://localhost/go".into())], "browser"),
            (vec![start(), Update(url(None)), Update(LoginUpdate::Prompt { message: "Code".into(), placeholder: None }), M(Message::Submit(omp.clone())), M(Message::Input(omp.clone(), "abc".into())), M(Message::Submit(omp.clone()))],
                vec![Message::SignIn(omp.clone()), Message::Input(omp.clone(), "abc".into())], "browser"),
            (vec![start(), M(Message::Cancel(omp.clone())), Update(LoginUpdate::Succeeded { account: None })], vec![Message::SignIn(omp.clone()), Message::Cancel(omp.clone())], "cancelled"),
            (vec![start(), Update(LoginUpdate::Failed("denied".into())), out()], vec![Message::SignIn(omp.clone()), Message::SignOut(omp.clone())], "idle"),
            (vec![out(), out(), listed(), M(Message::Remove(omp.clone(), Some(5))), M(Message::Remove(omp.clone(), Some(7))), Removed(Ok(Some("ANTHROPIC_API_KEY".into())))], vec![Message::SignOut(omp.clone()), removed.clone()], "removed; still"),
            (vec![out(), Listed(Err(Error::new(Errc::Closed, "gone")))], vec![Message::SignOut(omp.clone())], "Can't read"),
            (vec![out(), listed(), M(Message::Remove(omp.clone(), Some(7))), Removed(Err(Error::new(Errc::InvalidArgument, "bad")))], vec![Message::SignOut(omp.clone()), removed], "Sign out failed"),
        ];
        for (i, (steps, want, shown)) in cases.into_iter().enumerate() {
            let mut s = State::new(vec![row("omp", true), row("codex", false)]);
            let mut events = Vec::new();
            for step in steps {
                match step {
                    M(m) => events.extend(s.update(m)),
                    Update(u) => s.login_update(&omp, u),
                    Listed(result) => s.credentials(&omp, result),
                    Removed(result) => s.signed_out(&omp, &result),
                }
            }
            assert_eq!(events, want, "case {i}");
            let state = format!("{:?} {:?}", s.logins.get(&omp), s.sign_outs.get(&omp)).to_lowercase();
            assert!(state.contains(&shown.to_lowercase()) || (shown == "idle" && s.logins.get(&omp).is_none()), "case {i}: {state}");
        }
    }
}
