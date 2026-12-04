//! Full-app tests of `omgui_ui_settings::settings::models::signin`.

use omgui_settings::models::login::{Auth, Credential, LoginUpdate, ProviderEntry, ProviderKey, Removal};
use omgui_ui_settings::settings::models::{Load, Msg as ModelsMsg, own};
use omgui_ui_kit::style::Tone;
use crate::app::Lifecycle as _;
use omgui_ui_settings::settings::models::StateAccess as _;
use omgui_ui_settings::settings::models::signin::*;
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
