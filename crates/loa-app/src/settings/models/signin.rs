//! Sign in: every provider of every harness with its authentication state, the login flow over
//! [`LoginUpdate`]s, and signing out by removing one picked stored sign in.

use std::collections::HashMap;

use iced::futures::SinkExt;
use iced::widget::{column, row};
use iced::{Alignment, Element, Fill, Task};
use loa_settings::models::login::{Auth, Credential, LoginUpdate, ProviderEntry, ProviderKey};
use loa_util::error::Result;

use super::{Load, Msg as ModelsMsg, own};
use crate::settings::{action, dot, field, scroll, section};
use crate::app::{App, Message};
use crate::kit::style::{ButtonKind, Tone};
use crate::kit::theme::{SpaceRole, TextRole, sp};
use crate::kit::widgets::{label, mono_block};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Msg {
    SignIn(ProviderKey),
    Cancel(ProviderKey),
    Input(ProviderKey, String),
    Submit(ProviderKey),
    /// Returns a finished row to idle.
    Dismiss(ProviderKey),
    /// Lists a signed in row's stored sign ins to pick one to remove.
    SignOut(ProviderKey),
    Remove(ProviderKey, Option<i64>),
    CancelSignOut(ProviderKey),
    OpenUrl(String),
    CopyUrl(String),
}

/// What a row shows about its login.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Login {
    Starting { progress: Option<String> },
    /// The URL is shown; `copy_url` is the launch URL when the harness sent one.
    Browser { url: String, copy_url: String, instructions: Option<String>, progress: Option<String>, prompt: Option<Prompt> },
    Succeeded { account: Option<String> },
    Failed { message: String },
    Cancelled,
}

impl Login {
    fn running(&self) -> bool { matches!(self, Self::Starting { .. } | Self::Browser { .. }) }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Prompt { message: String, placeholder: Option<String>, input: String }

#[derive(Clone, Debug, PartialEq, Eq)]
enum SignOut {
    Reading,
    Confirm(Vec<Credential>),
    Removing,
    /// The outcome, shown until dismissed.
    Done { message: String, tone: Tone },
}

impl SignOut {
    fn open(&self) -> bool { !matches!(self, Self::Done { .. }) }
}

/// The provider rows and the login and sign out state of each; a missing key is idle.
#[derive(Debug, Default)]
pub struct State { providers: Vec<ProviderEntry>, logins: HashMap<ProviderKey, Login>, sign_outs: HashMap<ProviderKey, SignOut> }

impl State {
    pub fn new(providers: Vec<ProviderEntry>) -> Self { Self { providers, ..Self::default() } }

    /// Replaces the rows; logins and sign outs of rows still present go on, except listed stored sign ins.
    pub fn set_providers(&mut self, providers: Vec<ProviderEntry>) {
        let present = |key: &ProviderKey| providers.iter().any(|e| &e.key == key);
        self.logins.retain(|key, _| present(key));
        self.sign_outs.retain(|key, s| present(key) && !matches!(s, SignOut::Confirm(_)));
        self.providers = providers;
    }

    fn running(&self, key: &ProviderKey) -> bool { self.logins.get(key).is_some_and(Login::running) }
    fn sign_out_open(&self, key: &ProviderKey) -> bool { self.sign_outs.get(key).is_some_and(SignOut::open) }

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
        let Some(state) = self.logins.get_mut(key).filter(|s| s.running()) else { return };
        let (progress, prompt) = match state {
            Login::Starting { progress } => (progress, None),
            Login::Browser { progress, prompt, .. } => (progress, Some(prompt)),
            _ => return,
        };
        match update {
            LoginUpdate::Url { url, launch_url, instructions } => {
                let (progress, prompt) = (progress.take(), prompt.and_then(Option::take));
                *state = Login::Browser { copy_url: launch_url.unwrap_or_else(|| url.clone()), url, instructions, progress, prompt };
            }
            LoginUpdate::Progress(message) => *progress = Some(message),
            // The user cannot have a code before visiting the URL.
            LoginUpdate::Prompt { message, placeholder } => {
                if let Some(prompt) = prompt {
                    *prompt = Some(Prompt { message, placeholder, input: String::new() });
                }
            }
            LoginUpdate::Succeeded { account } => {
                *state = Login::Succeeded { account: account.clone() };
                if let Some(entry) = self.providers.iter_mut().find(|e| &e.key == key && matches!(e.auth, Auth::Login { .. })) {
                    entry.auth = Auth::Login { signed_in: true, account };
                }
            }
            LoginUpdate::Failed(message) => *state = Login::Failed { message },
            LoginUpdate::Cancelled => *state = Login::Cancelled,
        }
    }

    /// Applies `m`; returns the message the app acts on.
    fn reduce(&mut self, m: Msg) -> Option<Msg> {
        match m {
            Msg::SignIn(key) => {
                let login = self.providers.iter().any(|e| e.key == key && matches!(e.auth, Auth::Login { .. }));
                (login && !self.running(&key) && !self.sign_out_open(&key)).then(|| {
                    self.sign_outs.remove(&key);
                    self.logins.insert(key.clone(), Login::Starting { progress: None });
                    Msg::SignIn(key)
                })
            }
            Msg::Cancel(key) => self.running(&key).then(|| {
                self.logins.insert(key.clone(), Login::Cancelled);
                Msg::Cancel(key)
            }),
            Msg::Input(key, value) => {
                if let Some(Login::Browser { prompt: Some(p), .. }) = self.logins.get_mut(&key) {
                    p.input = value;
                }
                None
            }
            Msg::Submit(key) => {
                let Some(Login::Browser { prompt, .. }) = self.logins.get_mut(&key) else { return None };
                let text = prompt.take_if(|p| !p.input.trim().is_empty())?.input;
                Some(Msg::Input(key, text))
            }
            Msg::Dismiss(key) => {
                if !self.running(&key) {
                    self.logins.remove(&key);
                }
                if !self.sign_out_open(&key) {
                    self.sign_outs.remove(&key);
                }
                None
            }
            Msg::SignOut(key) => {
                let signed_in = self.providers.iter().any(|e| e.key == key && matches!(e.auth, Auth::Login { signed_in: true, .. }));
                (signed_in && !self.running(&key) && !self.sign_out_open(&key)).then(|| {
                    self.logins.remove(&key);
                    self.sign_outs.insert(key.clone(), SignOut::Reading);
                    Msg::SignOut(key)
                })
            }
            Msg::Remove(key, credential) => {
                let listed = matches!(self.sign_outs.get(&key), Some(SignOut::Confirm(c)) if c.iter().any(|c| c.id == credential));
                listed.then(|| {
                    self.sign_outs.insert(key.clone(), SignOut::Removing);
                    Msg::Remove(key, credential)
                })
            }
            Msg::CancelSignOut(key) => {
                if matches!(self.sign_outs.get(&key), Some(SignOut::Reading | SignOut::Confirm(_))) {
                    self.sign_outs.remove(&key);
                }
                None
            }
            // Only the URLs of a login at its browser step leave the screen.
            Msg::OpenUrl(u) => self.logins.values().any(|l| matches!(l, Login::Browser { url, .. } if *url == u)).then_some(Msg::OpenUrl(u)),
            Msg::CopyUrl(u) => self.logins.values().any(|l| matches!(l, Login::Browser { copy_url, .. } if *copy_url == u)).then_some(Msg::CopyUrl(u)),
        }
    }

    pub fn view(&self) -> Element<'_, Message> {
        let mut harnesses: Vec<&str> = self.providers.iter().map(|e| e.harness_name.as_str()).collect();
        harnesses.dedup();
        let groups = harnesses.into_iter().map(|h| section(h, column(self.providers.iter().filter(|e| e.harness_name == h).map(|e| self.row(e))).spacing(sp(SpaceRole::M))));
        let list = column(groups).spacing(sp(SpaceRole::L));
        scroll(if self.providers.is_empty() { column![label("No providers", TextRole::Label, Tone::Muted)] } else { list })
    }

    fn row<'a>(&'a self, entry: &'a ProviderEntry) -> Element<'a, Message> {
        let key = &entry.key;
        let login = self.logins.get(key);
        let (on, status, detail) = match &entry.auth {
            Auth::Login { signed_in, account } => (*signed_in, account.as_ref().map_or_else(|| (if *signed_in { "Signed in" } else { "Not signed in" }).to_owned(), |a| format!("Signed in as {a}")), None),
            Auth::ApiKey { configured_via, instructions } => (configured_via.is_some(), configured_via.as_ref().map_or_else(|| "Not configured".to_owned(), |s| format!("Configured via {s}")), Some(instructions)),
            Auth::Unavailable { reason } => (false, "Unavailable".to_owned(), Some(reason)),
        };
        let idle = matches!(login, None | Some(Login::Cancelled));
        let sign_in = match (&entry.auth, login) {
            (Auth::Login { .. }, Some(Login::Failed { .. })) => Some("Retry"),
            (Auth::Login { .. }, Some(Login::Succeeded { .. })) => Some("Sign in again"),
            (Auth::Login { signed_in: true, .. }, _) if idle => Some("Sign in again"),
            (Auth::Login { .. }, _) if idle => Some("Sign in"),
            _ => None,
        };
        let head = row![dot(if on { Tone::Ok } else { Tone::Faint }), label(&entry.name, TextRole::Body, Tone::Normal), label(status, TextRole::Caption, if on { Tone::Ok } else { Tone::Muted })];
        // Both wait while the row's sign out is open; only a signed in row signs out.
        let enabled = |m: Msg, enabled: bool| (enabled && !self.sign_out_open(key)).then(|| own(ModelsMsg::SignIn(m)));
        let signed_in = matches!(entry.auth, Auth::Login { signed_in: true, .. });
        let head = head.push(sign_in.map(|s| action(s, ButtonKind::Secondary, enabled(Msg::SignIn(key.clone()), true))));
        let head = head.push(sign_in.map(|_| action("Sign out", ButtonKind::Danger, enabled(Msg::SignOut(key.clone()), signed_in))));
        let detail = detail.map(|d| label(d, TextRole::Caption, Tone::Muted));
        let sign_out = self.sign_outs.get(key).map(|s| sign_out_view(key, s));
        column![head.spacing(sp(SpaceRole::S)).align_y(Alignment::Center), detail, login.map(|l| login_view(key, l)), sign_out].spacing(sp(SpaceRole::Xs)).width(Fill).into()
    }
}

fn on(m: Msg) -> Option<Message> { Some(own(ModelsMsg::SignIn(m))) }

/// The login flow part of a row.
fn login_view<'a>(key: &ProviderKey, login: &'a Login) -> Element<'a, Message> {
    let note = |s: String, tone| label(s, TextRole::Label, tone);
    let dismiss = || action("Dismiss", ButtonKind::Ghost, on(Msg::Dismiss(key.clone())));
    let cancel = || action("Cancel", ButtonKind::Ghost, on(Msg::Cancel(key.clone())));
    let (lines, button) = match login {
        Login::Starting { progress } => (column![note("Waiting for the sign in URL…".into(), Tone::Muted)].push(progress.as_ref().map(|p| note(p.clone(), Tone::Muted))), cancel()),
        Login::Browser { url, copy_url, instructions, progress, prompt } => {
            let open = row![action("Copy", ButtonKind::Ghost, on(Msg::CopyUrl(copy_url.clone()))), action("Open browser", ButtonKind::Primary, on(Msg::OpenUrl(url.clone())))];
            let prompt = prompt.as_ref().map(|p| {
                let submit = (!p.input.trim().is_empty()).then(|| own(ModelsMsg::SignIn(Msg::Submit(key.clone()))));
                let input_key = key.clone();
                let input = field(p.placeholder.as_deref().unwrap_or(""), &p.input, move |v| own(ModelsMsg::SignIn(Msg::Input(input_key.clone(), v))));
                column![note(p.message.clone(), Tone::Normal), row![input.on_submit_maybe(submit.clone()), action("Submit", ButtonKind::Primary, submit)].spacing(sp(SpaceRole::S))].spacing(sp(SpaceRole::Xs))
            });
            let lines = column![mono_block(url.as_str()), open.spacing(sp(SpaceRole::S))].push(instructions.as_ref().map(|i| note(i.clone(), Tone::Normal))).push(progress.as_ref().map(|p| note(p.clone(), Tone::Muted)));
            (lines.push(note("Waiting for sign in to finish in the browser…".into(), Tone::Muted)).push(prompt), cancel())
        }
        Login::Succeeded { account } => (column![note(account.as_ref().map_or_else(|| "Signed in".to_owned(), |a| format!("Signed in as {a}")), Tone::Ok)], dismiss()),
        Login::Failed { message } => (column![note(format!("Sign in failed: {message}"), Tone::Danger)], dismiss()),
        Login::Cancelled => (column![note("Sign in cancelled".into(), Tone::Muted)], dismiss()),
    };
    lines.push(button).spacing(sp(SpaceRole::Xs)).into()
}

/// The sign out part of a row: the stored sign ins to pick from, its progress or its outcome.
fn sign_out_view<'a>(key: &ProviderKey, sign_out: &'a SignOut) -> Element<'a, Message> {
    let note = |s: &'a str, tone| label(s, TextRole::Label, tone);
    let cancel = || action("Cancel", ButtonKind::Ghost, on(Msg::CancelSignOut(key.clone())));
    let lines = match sign_out {
        SignOut::Reading => column![note("Reading the stored sign ins…", Tone::Muted), cancel()],
        SignOut::Confirm(credentials) => {
            let rows = credentials.iter().map(|c| {
                let about = column![label(c.label.as_str(), TextRole::Body, Tone::Normal), label(c.detail.as_str(), TextRole::Caption, Tone::Muted)].width(Fill);
                let remove = action("Remove", ButtonKind::Danger, on(Msg::Remove(key.clone(), c.id)));
                row![about].push(c.active.then(|| label("In use", TextRole::Caption, Tone::Ok))).push(remove).spacing(sp(SpaceRole::S)).align_y(Alignment::Center).into()
            });
            column![note("Remove which sign in?", Tone::Normal)].extend(rows).push(cancel())
        }
        SignOut::Removing => column![note("Signing out…", Tone::Muted)],
        SignOut::Done { message, tone } => column![note(message, *tone), action("Dismiss", ButtonKind::Ghost, on(Msg::Dismiss(key.clone())))],
    };
    lines.spacing(sp(SpaceRole::Xs)).into()
}

/// Applies a row's control, then runs what it asks of the backend.
pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let Load::Ready(state) = &mut app.models.signin else { return Task::none() };
    let Some(intent) = state.reduce(msg) else { return Task::none() };
    let backend = app.services.models.clone();
    match intent {
        Msg::SignIn(key) => {
            let login = key.clone();
            let updates = iced::stream::channel(16, async move |mut out| {
                let mut updates = backend.login(login);
                while let Some(update) = updates.recv().await {
                    if out.send(update).await.is_err() {
                        break;
                    }
                }
            });
            Task::run(updates, move |update| own(ModelsMsg::Login(key.clone(), update)))
        }
        Msg::OpenUrl(url) => {
            if let Err(error) = app.services.opener.open_url(&url) {
                app.notify(format!("The browser did not open ({error}); copy the URL instead"));
            }
            Task::none()
        }
        Msg::CopyUrl(url) => iced::clipboard::write(url),
        Msg::Cancel(key) => {
            backend.cancel(&key);
            Task::none()
        }
        Msg::Input(key, text) => {
            backend.submit_input(&key, text);
            Task::none()
        }
        Msg::SignOut(key) => {
            let provider = key.clone();
            Task::perform(async move { backend.credentials(&provider).await }, move |r| own(ModelsMsg::Credentials(key.clone(), r)))
        }
        Msg::Remove(key, credential) => {
            let provider = key.clone();
            Task::perform(async move { backend.sign_out(&provider, credential).await }, move |r| own(ModelsMsg::SignedOut(key.clone(), r)))
        }
        _ => Task::none(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loa_util::error::{Errc, Error};

    fn key() -> ProviderKey { ProviderKey::new("omp", "anthropic") }

    #[test]
    fn logins_and_sign_outs_reduce_to_intents() {
        let entry = |harness: &str, signed_in| ProviderEntry { key: ProviderKey::new(harness, "anthropic"), name: "anthropic".into(), harness_name: harness.into(), auth: Auth::Login { signed_in, account: None } };
        let url = LoginUpdate::Url { url: "https://auth.example".into(), launch_url: Some("http://localhost/go".into()), instructions: None };
        let listed = || Ok(vec![Credential { id: Some(7), label: "me".into(), detail: "OAuth".into(), active: true }]);
        let (start, out) = (Msg::SignIn(key()), Msg::SignOut(key()));
        // (messages, then a login update / listed sign ins / removal, intents, state text)
        type Step = Box<dyn Fn(&mut State)>;
        let cases: Vec<(Vec<Msg>, Step, Vec<Msg>, &str)> = vec![
            (vec![start.clone(), start.clone()], Box::new(|_| {}), vec![start.clone()], "starting"),
            (vec![start.clone(), Msg::Cancel(key())], Box::new(|s| s.login_update(&key(), LoginUpdate::Succeeded { account: None })), vec![start.clone(), Msg::Cancel(key())], "cancelled"),
            (vec![start.clone()], Box::new(move |s| s.login_update(&key(), url.clone())), vec![start.clone()], "browser"),
            (vec![out.clone(), out.clone()], Box::new(move |s| s.credentials(&key(), listed())), vec![out.clone()], "confirm"),
            (vec![out.clone()], Box::new(|s| s.credentials(&key(), Err(Error::new(Errc::Closed, "gone")))), vec![out.clone()], "can't read"),
        ];
        for (i, (messages, step, want, shown)) in cases.into_iter().enumerate() {
            let mut s = State::new(vec![entry("omp", true), entry("codex", false)]);
            let intents: Vec<Msg> = messages.into_iter().filter_map(|m| s.reduce(m)).collect();
            step(&mut s);
            let state = format!("{:?} {:?}", s.logins.get(&key()), s.sign_outs.get(&key())).to_lowercase();
            assert_eq!(intents, want, "case {i}");
            assert!(state.contains(shown), "case {i}: {state}");
        }
    }
}
