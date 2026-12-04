use std::collections::HashMap;

use iced::futures::SinkExt;
use iced::widget::{column, row};
use iced::{Alignment, Element, Fill, Task};
use omgui_settings::models::login::{Auth, Credential, LoginUpdate, ProviderEntry, ProviderKey, Removal};
use omgui_util::error::Result;

use super::{Load, Msg as ModelsMsg, own};
use crate::kit::widgets::{action, dot, field, label, mono_block, scroll, section};
use crate::app::{App, Message};
use crate::kit::style::{ButtonKind, Tone};
use crate::kit::theme::{SpaceRole, TextRole, sp};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Msg {
    SignIn(ProviderKey),
    Cancel(ProviderKey),
    Input(ProviderKey, String),
    Submit(ProviderKey),
    Dismiss(ProviderKey),
    SignOut(ProviderKey),
    Remove(ProviderKey, u64, Credential),
    CancelSignOut(ProviderKey),
    OpenUrl(String),
    CopyUrl(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Login {
    Starting { progress: Option<String> },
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
    Reading(u64),
    Confirm(u64, Vec<Credential>),
    Removing(u64),
    Done { message: String, tone: Tone },
}

impl SignOut {
    fn open(&self) -> bool { !matches!(self, Self::Done { .. }) }
}

#[derive(Debug, Default)]
pub struct State { next_request: u64, providers: Vec<ProviderEntry>, logins: HashMap<ProviderKey, Login>, sign_outs: HashMap<ProviderKey, SignOut> }

impl State {
    pub fn new(providers: Vec<ProviderEntry>) -> Self { Self { providers, ..Self::default() } }

    pub fn set_providers(&mut self, providers: Vec<ProviderEntry>) {
        let present = |key: &ProviderKey| providers.iter().any(|e| &e.key == key);
        self.logins.retain(|key, _| present(key));
        self.sign_outs.retain(|key, flow| {
            match flow {
                SignOut::Removing(_) => return true,
                SignOut::Done { .. } => return present(key),
                SignOut::Reading(_) | SignOut::Confirm(_, _) => {}
            }
            let old = self.providers.iter().find(|entry| &entry.key == key);
            let new = providers.iter().find(|entry| &entry.key == key);
            old.zip(new).is_some_and(|(old, new)| old.auth == new.auth && old.removal == new.removal && removal_action(new).is_some())
        });
        self.providers = providers;
    }

    fn running(&self, key: &ProviderKey) -> bool { self.logins.get(key).is_some_and(Login::running) }
    fn sign_out_open(&self, key: &ProviderKey) -> bool { self.sign_outs.get(key).is_some_and(SignOut::open) }

    pub fn credentials(&mut self, key: &ProviderKey, request: u64, result: Result<Vec<Credential>>) {
        let Some(sign_out) = self.sign_outs.get_mut(key).filter(|s| **s == SignOut::Reading(request)) else { return };
        *sign_out = match result {
            Ok(credentials) if credentials.is_empty() => SignOut::Done { message: "No stored sign in to remove".into(), tone: Tone::Muted },
            Ok(credentials) => SignOut::Confirm(request, credentials),
            Err(error) => SignOut::Done { message: format!("Can't read the stored sign ins: {error}"), tone: Tone::Danger },
        };
    }

    pub fn signed_out(&mut self, key: &ProviderKey, request: u64, result: &Result<Option<String>>) {
        let Some(sign_out) = self.sign_outs.get_mut(key).filter(|s| **s == SignOut::Removing(request)) else { return };
        *sign_out = match result {
            Ok(None) => SignOut::Done { message: "Sign in removed".into(), tone: Tone::Ok },
            Ok(Some(source)) => SignOut::Done { message: format!("Sign in removed; still signed in through {source}"), tone: Tone::Warn },
            Err(error) => SignOut::Done { message: format!("Sign out failed: {error}"), tone: Tone::Danger },
        };
    }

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
                let signed_in = self.providers.iter().any(|e| e.key == key && removal_action(e).is_some());
                (signed_in && !self.running(&key) && !self.sign_out_open(&key)).then(|| {
                    self.logins.remove(&key);
                    self.next_request += 1;
                    self.sign_outs.insert(key.clone(), SignOut::Reading(self.next_request));
                    Msg::SignOut(key)
                })
            }
            Msg::Remove(key, request, credential) => {
                let listed = matches!(self.sign_outs.get(&key), Some(SignOut::Confirm(current, c)) if *current == request && c.contains(&credential));
                listed.then(|| {
                    self.sign_outs.insert(key.clone(), SignOut::Removing(request));
                    Msg::Remove(key, request, credential)
                })
            }
            Msg::CancelSignOut(key) => {
                if matches!(self.sign_outs.get(&key), Some(SignOut::Reading(_) | SignOut::Confirm(_, _))) {
                    self.sign_outs.remove(&key);
                }
                None
            }
            Msg::OpenUrl(u) => self.logins.values().any(|l| matches!(l, Login::Browser { url, .. } if *url == u)).then_some(Msg::OpenUrl(u)),
            Msg::CopyUrl(u) => self.logins.values().any(|l| matches!(l, Login::Browser { copy_url, .. } if *copy_url == u)).then_some(Msg::CopyUrl(u)),
        }
    }

    pub fn view(&self) -> Element<'_, Message> {
        let mut harnesses: Vec<&str> = self.providers.iter().map(|e| e.harness_name.as_str()).collect();
        harnesses.dedup();
        let groups = harnesses.into_iter().map(|h| section(None, h, column(self.providers.iter().filter(|e| e.harness_name == h).map(|e| self.row(e))).spacing(sp(SpaceRole::M))));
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
        let enabled = |m: Msg, enabled: bool| (enabled && !self.sign_out_open(key)).then(|| own(ModelsMsg::SignIn(m)));
        let head = head.push(sign_in.map(|s| action(s, ButtonKind::Secondary, enabled(Msg::SignIn(key.clone()), true))));
        let head = head.push(sign_in.and(removal_action(entry)).map(|title| action(title, ButtonKind::Secondary, enabled(Msg::SignOut(key.clone()), true))));
        let detail = detail.map(|d| label(d, TextRole::Caption, Tone::Muted));
        let sign_out = self.sign_outs.get(key).map(|s| sign_out_view(key, s));
        column![head.spacing(sp(SpaceRole::S)).align_y(Alignment::Center), detail, login.map(|l| login_view(key, l)), sign_out].spacing(sp(SpaceRole::Xs)).width(Fill).into()
    }
}

fn removal_action(entry: &ProviderEntry) -> Option<&'static str> {
    if !matches!(entry.auth, Auth::Login { signed_in: true, .. }) { return None }
    match entry.removal {
        Removal::Listed => Some("Check for stored sign-ins"),
        Removal::Command(_) => Some("Review sign out"),
        Removal::Unsupported => None,
    }
}

fn on(m: Msg) -> Option<Message> { Some(own(ModelsMsg::SignIn(m))) }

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

fn sign_out_view<'a>(key: &ProviderKey, sign_out: &'a SignOut) -> Element<'a, Message> {
    let note = |s: &'a str, tone| label(s, TextRole::Label, tone);
    let cancel = || action("Cancel", ButtonKind::Ghost, on(Msg::CancelSignOut(key.clone())));
    let lines = match sign_out {
        SignOut::Reading(_) => column![note("Reading the stored sign ins…", Tone::Muted), cancel()],
        SignOut::Confirm(request, credentials) => {
            let rows = credentials.iter().map(|c| {
                let about = column![label(c.label.as_str(), TextRole::Body, Tone::Normal), label(c.detail.as_str(), TextRole::Caption, Tone::Muted)].width(Fill);
                let remove = action("Remove", ButtonKind::Danger, on(Msg::Remove(key.clone(), *request, c.clone())));
                row![about].push(c.active.then(|| label("In use", TextRole::Caption, Tone::Ok))).push(remove).spacing(sp(SpaceRole::S)).align_y(Alignment::Center).into()
            });
            column![note("Remove which sign in?", Tone::Normal)].extend(rows).push(cancel())
        }
        SignOut::Removing(_) => column![note("Signing out…", Tone::Muted)],
        SignOut::Done { message, tone } => column![note(message, *tone), action("Dismiss", ButtonKind::Ghost, on(Msg::Dismiss(key.clone())))],
    };
    lines.spacing(sp(SpaceRole::Xs)).into()
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let (models, services) = app.state_with_services::<super::State>();
    let Load::Ready(state) = &mut models.signin else { return Task::none() };
    let Some(intent) = state.reduce(msg) else { return Task::none() };
    let backend = services.models.clone();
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
            let request = state.next_request;
            let Some(provider) = state.providers.iter().find(|e| e.key == key).cloned() else { return Task::none() };
            Task::perform(async move { backend.credentials(&provider).await }, move |r| own(ModelsMsg::Credentials(key.clone(), request, r)))
        }
        Msg::Remove(key, request, credential) => {
            let Some(provider) = state.providers.iter().find(|e| e.key == key).cloned() else { return Task::none() };
            Task::perform(async move { backend.sign_out(&provider, &credential).await }, move |r| own(ModelsMsg::SignedOut(key.clone(), request, r)))
        }
        _ => Task::none(),
    }
}

#[cfg(test)]
mod tests {
    use crate::app::Lifecycle as _;
    use crate::settings::models::StateAccess as _;
    use super::*;
    use omgui_util::error::{Errc, Error};

    fn key() -> ProviderKey { ProviderKey::new("omp", "anthropic") }

    fn provider() -> ProviderEntry {
        ProviderEntry {
            key: key(), removal: Removal::Listed, name: "Anthropic".into(), harness_name: "OMP".into(),
            auth: Auth::Login { signed_in: true, account: None },
        }
    }

    fn saved() -> Credential {
        Credential { id: Some(7), label: "Saved account".into(), detail: "OAuth".into(), active: true }
    }

    #[test]
    fn residual_sign_in_survives_the_model_update_and_provider_reload() {
        let mut test = crate::app::tests::TestApp::test("omp");
        let mut dispatch = |msg| drop(test.app.update(own(msg)));
        dispatch(ModelsMsg::Providers(0, vec![provider()]));
        dispatch(ModelsMsg::SignIn(Msg::SignOut(key())));
        dispatch(ModelsMsg::Credentials(key(), 1, Ok(vec![saved()])));
        let unrelated = ProviderEntry { key: ProviderKey::new("codex", "codex"), ..provider() };
        dispatch(ModelsMsg::Providers(0, vec![unrelated, provider()]));
        dispatch(ModelsMsg::SignIn(Msg::Remove(key(), 1, saved())));
        let residual = ProviderEntry {
            auth: Auth::ApiKey { configured_via: Some("ANTHROPIC_API_KEY".into()), instructions: String::new() },
            removal: Removal::Unsupported, ..provider()
        };
        dispatch(ModelsMsg::Providers(0, vec![residual.clone()]));
        dispatch(ModelsMsg::SignedOut(key(), 1, Ok(Some("ANTHROPIC_API_KEY".into()))));
        dispatch(ModelsMsg::Providers(1, vec![residual.clone()]));
        dispatch(ModelsMsg::Providers(0, Vec::new()));
        let Load::Ready(state) = &test.app.models().signin else { panic!("missing sign in rows") };
        assert_eq!(state.providers, [residual]);
        assert_eq!(state.sign_outs.get(&key()), Some(&SignOut::Done {
            message: "Sign in removed; still signed in through ANTHROPIC_API_KEY".into(), tone: Tone::Warn,
        }));
    }

    #[test]
    fn removal_requires_native_support_and_a_listed_account() {
        let unsupported = ProviderEntry { removal: Removal::Unsupported, ..provider() };
        assert_eq!(removal_action(&unsupported), None);
        let mut state = State::new(vec![unsupported]);
        assert!(state.reduce(Msg::SignOut(key())).is_none());

        let listed = provider();
        assert_eq!(removal_action(&listed), Some("Check for stored sign-ins"));
        state.set_providers(vec![listed]);
        assert!(state.reduce(Msg::SignOut(key())).is_some());
        state.credentials(&key(), 1, Ok(Vec::new()));
        assert_eq!(state.sign_outs[&key()], SignOut::Done { message: "No stored sign in to remove".into(), tone: Tone::Muted });
        assert!(state.reduce(Msg::Remove(key(), 1, saved())).is_none());
    }

    #[test]
    fn replaced_identity_invalidates_confirmation_and_stale_replies() {
        let identity = |name: &str| Auth::Login { signed_in: true, account: Some(name.into()) };
        let alice = ProviderEntry { auth: identity("Alice"), ..provider() };
        let bob = ProviderEntry { auth: identity("Bob"), ..provider() };
        let mut state = State::new(vec![alice.clone()]);
        state.reduce(Msg::SignOut(key()));
        state.credentials(&key(), 1, Ok(vec![saved()]));
        state.set_providers(vec![alice]);
        assert!(matches!(state.sign_outs[&key()], SignOut::Confirm(1, _)));
        state.set_providers(vec![bob.clone()]);
        assert!(state.reduce(Msg::Remove(key(), 1, saved())).is_none());
        state.reduce(Msg::SignOut(key()));
        state.credentials(&key(), 1, Ok(vec![saved()]));
        assert_eq!(state.sign_outs[&key()], SignOut::Reading(2));
        state.credentials(&key(), 2, Ok(vec![saved()]));
        assert!(state.reduce(Msg::Remove(key(), 1, saved())).is_none());
        assert!(state.reduce(Msg::Remove(key(), 2, saved())).is_some());
        state.signed_out(&key(), 1, &Ok(None));
        assert_eq!(state.sign_outs[&key()], SignOut::Removing(2));
        state.set_providers(vec![ProviderEntry { auth: Auth::Login { signed_in: false, account: None }, ..bob }]);
        assert_eq!(state.sign_outs[&key()], SignOut::Removing(2));
    }

    #[test]
    fn logins_and_sign_outs_reduce_to_intents() {
        let entry = |harness: &str, signed_in| ProviderEntry { removal: Removal::Listed, key: ProviderKey::new(harness, "anthropic"), name: "anthropic".into(), harness_name: harness.into(), auth: Auth::Login { signed_in, account: None } };
        let url = LoginUpdate::Url { url: "https://auth.example".into(), launch_url: Some("http://localhost/go".into()), instructions: None };
        let listed = || Ok(vec![Credential { id: Some(7), label: "me".into(), detail: "OAuth".into(), active: true }]);
        let (start, out) = (Msg::SignIn(key()), Msg::SignOut(key()));
        type Step = Box<dyn Fn(&mut State)>;
        let cases: Vec<(Vec<Msg>, Step, Vec<Msg>, &str)> = vec![
            (vec![start.clone(), start.clone()], Box::new(|_| {}), vec![start.clone()], "starting"),
            (vec![start.clone(), Msg::Cancel(key())], Box::new(|s| s.login_update(&key(), LoginUpdate::Succeeded { account: None })), vec![start.clone(), Msg::Cancel(key())], "cancelled"),
            (vec![start.clone()], Box::new(move |s| s.login_update(&key(), url.clone())), vec![start.clone()], "browser"),
            (vec![out.clone(), out.clone()], Box::new(move |s| s.credentials(&key(), 1, listed())), vec![out.clone()], "confirm"),
            (vec![out.clone()], Box::new(|s| s.credentials(&key(), 1, Err(Error::new(Errc::Closed, "gone")))), vec![out.clone()], "can't read"),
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
