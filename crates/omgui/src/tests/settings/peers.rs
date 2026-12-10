//! Full-app tests of `omgui_ui_settings::settings::peers`.

use std::net::Ipv4Addr;
use std::sync::Arc;
use omgui_p2p::Endpoint;
use omgui_settings::app::TailscaleMode;
use omgui_util::error::Result;
use omgui_ui_core::app::{App, Message};
use omgui_ui_session::sessions;
use panel::Edit;
use omgui_ui_settings::settings::peers::panel;
use crate::app::Lifecycle as _;
use omgui_ui_settings::settings::peers::*;

#[test]
fn peer_ids_and_recents_route_to_peers() {
    for (id, remote) in [("peer:abc:s1", true), ("omgui-1-2-3", false), ("peer", false)] {
        assert_eq!(sessions::remote::is_remote(id), remote);
    }
    let mut test = crate::app::tests::TestApp::test("omp");
    assert!(nodes(&test.app).iter().any(|n| n.local && n.key == test.app.services.node.key), "this machine is listed");
    test.send(Message::Shell(omgui_ui_core::shell::Msg::Sidebar(omgui_ui_core::shell::sidebar::Msg::Delete("peer:node:session".into()))));
    assert!(test.app.shell.notice.as_deref().unwrap_or_default().starts_with("A peer's session is deleted on its own node"));
}

#[test]
fn tailscale_modes_persist_and_preserve_unknown_keys() {
    let mut test = crate::app::tests::TestApp::test("omp");
    let path = test.app.services.config.path().to_owned();
    std::fs::write(&path, "version = 1\nfuture = true\n[network.tailscale]\nfuture_flag = 42\n").unwrap();

    for (mode, serialized) in [(TailscaleMode::System, "system"), (TailscaleMode::Builtin, "builtin"), (TailscaleMode::Off, "off")] {
        test.send(own(Msg::TailscaleMode(mode)));
        let config: toml::Table = std::fs::read_to_string(&path).unwrap().parse().unwrap();
        assert_eq!(config["network"]["tailscale"]["mode"].as_str(), Some(serialized));
        assert_eq!(config["network"]["tailscale"]["future_flag"].as_integer(), Some(42));
        assert_eq!(config["future"].as_bool(), Some(true));
        assert_eq!(test.app.peers().panel.tailscale.settings.mode, mode);
    }
}

#[test]
fn tailscale_invalid_hostname_leaves_valid_config_and_shows_inline_notice() {
    let mut test = crate::app::tests::TestApp::test("omp");
    test.send(own(Msg::TailscaleMode(TailscaleMode::Builtin)));
    test.send(own(Msg::Edit(Edit::TailscaleHostname("omgui-test".into()))));
    test.send(own(Msg::Edit(Edit::TailscaleSshRouting(false))));
    test.send(own(Msg::TailscaleSaveSettings));

    let store = test.app.services.config.clone();
    let settings = store.load().unwrap().network.effective_tailscale();
    assert_eq!(settings.hostname, "omgui-test");
    assert!(!settings.ssh_routing);
    let before = std::fs::read(store.path()).unwrap();

    test.send(own(Msg::Edit(Edit::TailscaleHostname("-bad".into()))));
    test.send(own(Msg::TailscaleSaveSettings));
    assert_eq!(std::fs::read(store.path()).unwrap(), before);
    let notice = test.app.peers().panel.tailscale.notice.as_deref().unwrap();
    assert!(notice.contains("hostname") && notice.contains("DNS label"));
    let mut ui = peers_view(&test.app);
    assert!(ui.find(notice).is_ok());
}

#[test]
fn tailscale_auth_key_clears_before_the_async_request_and_stays_out_of_config() {
    let mut test = crate::app::tests::TestApp::test("omp");
    test.send(own(Msg::TailscaleMode(TailscaleMode::Builtin)));
    let services = &test.app.services;
    let node = &services.node;
    let config = omgui_p2p::NodeConfig::new(test.dir.path().join("peer"), node.label.clone(), env!("CARGO_PKG_VERSION"));
    let stopped = omgui_p2p::Node::open(config, &node.identity, node.key_source.clone(), Arc::clone(&services.library), Arc::clone(&node.grants)).unwrap();
    services.application.peer_slot().set(Some(stopped));
    let key = "tskey-auth-test-only";
    let edit = Edit::TailscaleAuthKey(key.to_owned().into());
    assert!(!format!("{edit:?}").contains(key));
    test.send(own(Msg::Edit(edit)));
    let before = std::fs::read(test.app.services.config.path()).unwrap();

    let submit = test.app.update(own(Msg::TailscaleSubmitAuthKey));
    assert!(test.app.peers_mut().panel.tailscale.take_auth_key().is_none());
    test.run(submit);
    assert_eq!(test.app.peers().panel.tailscale.notice.as_deref(), Some("the peer endpoint is not running"));
    assert_eq!(std::fs::read(test.app.services.config.path()).unwrap(), before);
}

fn peers_view(app: &App) -> iced_test::Simulator<'_, Message> {
    iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1000.0, 800.0), view_tab(app, TAB).unwrap())
}

#[test]
fn tailscale_browser_button_opens_the_exact_login_url() {
    use omgui_contracts_account::UrlOpener;
    use omgui_p2p::{Availability, BuiltinTailscaleState, NodeStatus};
    use std::sync::Mutex;

    #[derive(Default)]
    struct BrowserOpener(Mutex<Vec<String>>);
    impl UrlOpener for BrowserOpener {
        fn open_url(&self, url: &str) -> Result<()> {
            self.0.lock().unwrap().push(url.to_owned());
            Ok(())
        }
    }

    let opened = Arc::new(BrowserOpener::default());
    let mut test = crate::app::tests::TestApp::test_with_opener("omp", opened.clone());
    test.send(own(Msg::TailscaleMode(TailscaleMode::Builtin)));
    let url = "https://login.example.com/register/a-b?state=123";
    let node = &test.app.services.node;
    test.app.peers_mut().panel.data.status = Some(NodeStatus {
        key: node.identity.public_key(),
        name: node.label.clone(),
        app_version: env!("CARGO_PKG_VERSION").into(),
        key_source: node.key_source.clone(),
        endpoint: Endpoint::Listening { udp: Vec::new(), tcp: (Ipv4Addr::LOCALHOST, 12345).into() },
        mdns: Availability::Off("disabled".into()),
        tailscale: Availability::Off("not connected".into()),
        builtin_tailscale: BuiltinTailscaleState::NeedsLogin { auth_url: Some(url.to_owned()) },
    });
    let mut ui = peers_view(&test.app);
    ui.click("Sign in in browser").unwrap();
    for message in ui.into_messages() { test.send(message); }
    assert_eq!(*opened.0.lock().unwrap(), [url]);
}

#[test]
fn peer_transport_badges_render() {
    use omgui_p2p::TransportKind;
    let badges = [
        (Some(TransportKind::Quic), "direct (QUIC)"),
        (Some(TransportKind::Tcp), "TCP fallback"),
        (Some(TransportKind::TailscaleDirect), "Tailscale direct"),
        (Some(TransportKind::TailscaleRelay), "Tailscale relay (DERP)"),
        (None, "disconnected"),
    ];
    for (transport, text) in badges {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(300.0, 80.0), panel::transport_badge(transport));
        assert!(ui.find(text).is_ok(), "missing {text}");
    }
}
