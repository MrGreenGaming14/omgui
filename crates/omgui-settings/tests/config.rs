use omgui_contracts_account::McpTransport;
use omgui_core::DecisionKind;
use omgui_settings::app::{BusySendMode, CHAT_TEXT_SIZE_DEFAULT, Config, ConfigStore, Relay, TailscaleMode, TailscaleSettings, UpdateChannel};
use omgui_settings::app::{ComposerGlowPalette, ComposerGlowSettings, ComposerGlowSource};
use omgui_util::error::Errc;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::Duration;

const FULL: &str = include_str!("fixtures/full.toml");

fn store_with(text: &str) -> (tempfile::TempDir, ConfigStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigStore::in_dir(dir.path());
    fs::write(store.path(), text).unwrap();
    (dir, store)
}

fn decode(text: &str) -> Config {
    ConfigStore::decode(text.as_bytes()).unwrap()
}

fn load_from_disk(store: &ConfigStore) -> Config {
    ConfigStore::in_dir(store.path().parent().unwrap()).load().unwrap()
}

fn raw(store: &ConfigStore) -> toml::Table {
    fs::read_to_string(store.path()).unwrap().parse().unwrap()
}

#[test]
fn full_config_loads_typed_and_round_trips() {
    let (_dir, store) = store_with(FULL);
    let c = store.load().unwrap();
    assert_eq!((c.project_tabs, c.harness.executable("omp")), (true, Some(Path::new("/opt/omp/bin/omp"))));
    assert_eq!((c.network.port, &c.network.relay, c.network.discovery.mdns), (4242, &Relay::Url("https://relay.example.test".into()), false));
    assert_eq!((c.updater.check_interval(), c.updater.channel), (Duration::from_secs(3600), UpdateChannel::Nightly));
    assert_eq!((c.unattended.for_kind(DecisionKind::Approval).unwrap().answer.as_str(), c.unattended.for_kind(DecisionKind::Question)), ("deny", None));
    assert!(matches!(&c.mcp_servers["files"].transport, McpTransport::Stdio { args, env, .. } if args.len() == 2 && env["LOG"] == "debug"));
    assert!(matches!(&c.mcp_servers["search"].transport, McpTransport::Http { url, .. } if url.ends_with("/sse")) && !c.mcp_servers["old"].enabled);
    let host = &c.remote_hosts["build"];
    assert_eq!((host.port, host.read_only, host.commands), (Some(2222), false, true));
    let project = c.project_tools("omgui");
    assert!(!project.mcp_tool_enabled("files", "delete") && project.mcp_tool_enabled("files", "read"));
    store.save(&c).unwrap();
    let mut after_save = c.clone();
    after_save.legacy_theme = None;
    assert_eq!(load_from_disk(&store), after_save);
    let mut expected = FULL.parse::<toml::Table>().unwrap();
    expected.remove("theme");
    expected.insert("profile".to_owned(), toml::Value::String("default".to_owned()));
    assert_eq!(raw(&store), expected, "every key survives a round trip unchanged except the legacy theme");
}

#[test]
fn session_hook_defaults_and_overrides_round_trip_independently() {
    use omgui_settings::app::SessionHook::{Advisor, Rules};
    let (_dir, store) = store_with("version = 1\n[interop]\nenabled = false\n[interop.harness.antigravity]\nfuture_option = true\n");
    let mut config = store.load().unwrap();
    for hook in [Rules, Advisor] {
        assert!(!config.interop.hook("antigravity", hook));
        assert!(config.interop.hook("codex", hook));
    }
    config.set_session_hook("antigravity", Advisor, true);
    config.set_session_hook("codex", Rules, false);
    store.save(&config).unwrap();
    let mut saved = load_from_disk(&store);
    assert_eq!(raw(&store)["interop"]["harness"]["antigravity"]["advisor"].as_bool(), Some(true));
    assert_eq!(raw(&store)["interop"]["harness"]["codex"]["app_rules"].as_bool(), Some(false));
    assert!(!saved.interop.hook("antigravity", Rules) && saved.interop.hook("antigravity", Advisor));
    assert!(!saved.interop.hook("codex", Rules) && saved.interop.hook("codex", Advisor));
    saved.set_session_hook("antigravity", Advisor, false);
    saved.set_session_hook("codex", Rules, true);
    store.save(&saved).unwrap();
    let reset = raw(&store);
    let rows = reset["interop"]["harness"].as_table().unwrap();
    assert!(!rows.contains_key("codex") && rows["antigravity"].get("advisor").is_none());
    assert_eq!(rows["antigravity"]["future_option"].as_bool(), Some(true));
}

#[test]
fn legacy_access_moves_to_the_adapter_that_supported_the_value() {
    for (mode, owner) in [("acceptEdits", "claude-code"), ("write", "omp")] {
        let (_dir, store) = store_with(&format!("version = 1\n[harness]\ndefault = \"omp\"\napproval_mode = \"{mode}\""));
        let config = store.load().unwrap();
        assert_eq!(config.harness.approval_modes.len(), 1);
        assert_eq!(config.harness.approval_modes[owner].mode, mode);
        store.save(&config).unwrap();
        assert!(raw(&store)["harness"].get("approval_mode").is_none());
        assert_eq!(load_from_disk(&store), config);
    }
}

#[test]
fn unknown_keys_survive_load_edit_save() {
    let (_dir, store) = store_with(include_str!("fixtures/unknown.toml"));
    store.edit(|c| c.mcp_servers.remove("drop")).unwrap();
    let edited = raw(&store);
    assert_eq!((edited["future_flag"].as_bool(), edited["network"]["x-mtu"].as_integer()), (Some(true), Some(1200)));
    assert!(matches!(edited["future_section"]["when"], toml::Value::Datetime(_)));
    assert_eq!((edited["unattended"]["plan"]["escalate_to"].as_str(), edited["mcp_servers"]["keep"]["x-color"].as_str()), (Some("owner"), Some("red")));
    assert_eq!((edited["mcp_servers"].get("drop"), edited["projects"]["p"]["future_digest_mode"].as_str()), (None, Some("dense")));
}

#[test]
fn invalid_config_names_the_key() {
    let invalid = [
        ("[network]\nport = \"high\"", "network.port"),
        ("[network]\nrelay = \"ftp://relay\"", "network.relay"),
        ("theme = 5", "theme"),
        ("[harness]\nexecutables = { omp = \"\" }", "harness.executables.omp"),
        ("[mcp_servers.s]\ncommand = \"a\"\nurl = \"https://b\"", "mcp_servers.s"),
        ("[mcp_servers.s]\nurl = \"localhost:80\"", "mcp_servers.s.url"),
        ("[remote_hosts.h]\nhost = \"h\"\nallowed_paths = [\"srv\"]", "remote_hosts.h.allowed_paths"),
        ("[unattended.approval]\ntimeout_secs = 5\nanswer = \"maybe\"", "unattended.approval.answer"),
        ("[unattended.form]\ntimeout_secs = 5\nanswer = \"[1]\"", "unattended.form.answer"),
        ("[unattended.question]\ntimeout_secs = 0\nanswer = \"yes\"", "unattended.question.timeout_secs"),
        ("chat_line_length = \"long\"", "chat_line_length"),
        ("chat_line_length = 19", "chat_line_length"),
        ("chat_line_length = 481", "chat_line_length"),
        ("chat_line_length = -5", "chat_line_length"),
        ("chat_text_size = \"big\"", "chat_text_size"),
        ("chat_text_size = 70", "chat_text_size"),
        ("chat_text_size = 85", "chat_text_size"),
        ("chat_text_size = 210", "chat_text_size"),
        ("chat_text_size = -10", "chat_text_size"),
        ("version = -1", "version"),
    ];
    for (snippet, key) in invalid {
        let text = if snippet.starts_with("version") { format!("{snippet}\n") } else { format!("version = 1\n{snippet}\n") };
        let err = ConfigStore::decode(text.as_bytes()).unwrap_err();
        assert!(err.code == Errc::InvalidArgument && err.msg.starts_with(&format!("`{key}` ")), "{text}: {err:?}");
    }
    for (text, code) in [("theme = \"dark\"\n", Errc::InvalidArgument), ("version = 1\n[network\n", Errc::Parse), ("version = 99\n", Errc::Unsupported), ("version = 0\n", Errc::Unsupported)] {
        assert_eq!(ConfigStore::decode(text.as_bytes()).unwrap_err().code, code, "{text}");
    }
}

#[test]
fn minimal_config_preserves_explicit_overrides_and_omits_unset_keys() {
    let (_dir, store) = store_with("version = 1\n[network]\nrelay = 'off'\n[surfaces]\nbrowser_capture = 'virtual-display'\n[mcp_servers.s]\ncommand = 'a'\n[remote_hosts.box]\nhost = 'box'\n");
    let c = store.load().unwrap();
    assert_eq!((c.network.port, c.harness.default.as_str()), (31415, "omp"));
    assert!(c.surfaces.video && c.remote_hosts["box"].read_only);
    assert_eq!(decode("version = 1").network.relay, Relay::Default);
    store.save(&c).unwrap();
    let saved = raw(&store);
    assert_eq!((saved["version"].as_integer(), saved["profile"].as_str()), (Some(1), Some("default")));
    assert_eq!(saved["network"]["relay"].as_str(), Some("off"));
    assert_eq!(saved["surfaces"]["browser_capture"].as_str(), Some("virtual-display"));
    assert!(!saved.contains_key("project_tabs"));
    assert!(saved["updater"].get("github_token").is_none());
    assert!(saved["mcp_servers"]["s"].get("args").is_none());
    assert_eq!(load_from_disk(&store), c);
}

#[test]
fn edits_save_only_changes_and_loads_see_external_edits() {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigStore::in_dir(dir.path());
    assert!(!store.edit(|c| c.project_tabs).unwrap() && !store.path().exists(), "an edit that changes nothing doesn't save");
    store.edit(|c| c.pinned.insert("s1".into())).unwrap();
    assert!(load_from_disk(&store).pinned.contains("s1"));
    let names: Vec<_> = fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(names, [store.path()], "no temp files are left");
    fs::write(store.path(), "version = 1\npinned = ['external', 's2']\n").unwrap();
    assert_eq!(store.load().unwrap().pinned, BTreeSet::from(["external".to_owned(), "s2".to_owned()]));
}

#[test]
fn legacy_theme_accepts_both_shapes_and_drops_on_save() {
    for (theme, name, accent) in [
        ("theme = 'dark'", "dark", None),
        ("[theme]\nname = 'nord'\naccent = '#88c0d0'", "nord", Some("#88c0d0")),
    ] {
        let (_dir, store) = store_with(&format!("version = 1\n{theme}\n"));
        let config = store.load().unwrap();
        let legacy = config.legacy_theme.as_ref().unwrap();
        assert_eq!(legacy.theme.as_str(), name);
        assert_eq!(legacy.overrides.get("accent").and_then(toml::Value::as_str), accent);
        store.save(&config).unwrap();
        assert!(raw(&store).get("theme").is_none());
    }
}

#[test]
fn profile_and_approved_scripts_round_trip() {
    let (_dir, store) = store_with("version = 1\n");
    store.edit(|c| {
        c.profile = "second".into();
        c.approved_scripts.insert("x.rhai".into());
    }).unwrap();
    let c = load_from_disk(&store);
    assert_eq!(c.profile, "second");
    assert_eq!(c.approved_scripts, BTreeSet::from(["x.rhai".to_owned()]));
}

#[test]
fn chat_preferences_decode_defaults_and_bounds() {
    for (text, expected) in [
        ("", (None, 100, false)),
        ("chat_text_size = 100\nexpand_chat_activity = false", (None, 100, false)),
        ("chat_line_length = 20\nchat_text_size = 80", (Some(20), 80, false)),
        ("chat_line_length = 480\nchat_text_size = 200", (Some(480), 200, false)),
        ("chat_line_length = 241\nchat_text_size = 150\nexpand_chat_activity = true", (Some(241), 150, true)),
    ] {
        let c = decode(&format!("version = 1\n{text}"));
        assert_eq!((c.chat_line_length, c.chat_text_size, c.expand_chat_activity), expected, "{text}");
    }
}

#[test]
fn chat_preferences_round_trip_and_reset_without_touching_reduce_motion() {
    let (_dir, store) = store_with("version = 1\nreduce_motion = true\nchat_text_size = 100\nexpand_chat_activity = false\n");
    store.save(&store.load().unwrap()).unwrap();
    let keys = ["chat_line_length", "chat_text_size", "expand_chat_activity"];
    let assert_omitted = |doc: &toml::Table| {
        for key in keys {
            assert!(!doc.contains_key(key), "{key} should be omitted: {doc:?}");
        }
    };
    assert_omitted(&raw(&store));

    store.edit(|c| {
        c.chat_line_length = Some(241);
        c.chat_text_size = 150;
        c.expand_chat_activity = true;
    }).unwrap();
    let saved = raw(&store);
    assert_eq!((saved[keys[0]].as_integer(), saved[keys[1]].as_integer(), saved[keys[2]].as_bool()), (Some(241), Some(150), Some(true)));
    let c = load_from_disk(&store);
    assert_eq!((c.chat_line_length, c.chat_text_size, c.expand_chat_activity), (Some(241), 150, true));

    store.edit(|c| {
        c.chat_line_length = None;
        c.chat_text_size = CHAT_TEXT_SIZE_DEFAULT;
        c.expand_chat_activity = false;
    }).unwrap();
    assert_omitted(&raw(&store));
    let c = load_from_disk(&store);
    assert_eq!((c.chat_line_length, c.chat_text_size, c.expand_chat_activity, c.reduce_motion), (None, 100, false, Some(true)));
}

#[test]
fn busy_message_mode_defaults_to_queue_and_preserves_steering_on_save() {
    let (_dir, store) = store_with("version = 1\n");
    assert_eq!(store.load().unwrap().busy_message_mode, BusySendMode::Queue);
    store.edit(|c| c.busy_message_mode = BusySendMode::Steer).unwrap();
    assert_eq!(raw(&store)["busy_message_mode"].as_str(), Some("steer"));
    assert_eq!(load_from_disk(&store).busy_message_mode, BusySendMode::Steer);
    store.edit(|c| c.busy_message_mode = BusySendMode::Queue).unwrap();
    assert!(!raw(&store).contains_key("busy_message_mode"));
    assert_eq!(load_from_disk(&store).busy_message_mode, BusySendMode::Queue);
}

#[test]
fn invalid_edit_leaves_the_file_unchanged() {
    let original = "version = 1\nchat_text_size = 120\n";
    let (_dir, store) = store_with(original);
    let err = store.edit(|c| c.chat_text_size = 125).unwrap_err();
    assert!(err.code == Errc::InvalidArgument && err.msg.starts_with("`chat_text_size` "), "{err:?}");
    assert_eq!(fs::read_to_string(store.path()).unwrap(), original);
}

#[test]
fn composer_glow_defaults_partial_config_and_reset_preserve_other_settings() {
    let defaults = ComposerGlowSettings::default();
    let absent = decode("version = 1");
    assert_eq!(absent.composer_glow, defaults);
    assert!(!toml::Table::try_from(&absent).unwrap().contains_key("composer_glow"));

    let (_dir, store) = store_with("version = 1\nchat_text_size = 120\n[composer_glow]\nsource = 'speech'\nfuture = 42\n");
    assert_eq!(store.load().unwrap().composer_glow, ComposerGlowSettings {
        source: ComposerGlowSource::Speech, ..defaults.clone()
    });
    store.edit(|c| c.composer_glow.palette = ComposerGlowPalette::Lime).unwrap();
    let saved = raw(&store);
    assert_eq!(saved["composer_glow"]["palette"].as_str(), Some("lime"));
    assert_eq!(saved["composer_glow"]["source"].as_str(), Some("speech"));
    assert_eq!(load_from_disk(&store).composer_glow.palette, ComposerGlowPalette::Lime);

    store.edit(|c| c.composer_glow = defaults.clone()).unwrap();
    assert_eq!(raw(&store)["composer_glow"], toml::Value::Table("future = 42".parse().unwrap()));
    let reset = load_from_disk(&store);
    assert_eq!((reset.composer_glow, reset.chat_text_size), (defaults, 120));
}

#[test]
fn composer_glow_rejects_invalid_colors_and_unknown_choices() {
    for (key, bad) in [
        ("palette", "'rainbow'"),
        ("source", "'output'"),
        ("colors", "['#123456']"),
        ("colors", "['#abcdef', '1234567', '#ffffff']"),
        ("colors", "['#abcdef', '#ffffff', '#12345g']"),
    ] {
        let text = format!("version = 1\n[composer_glow]\n{key} = {bad}");
        let err = ConfigStore::decode(text.as_bytes()).unwrap_err();
        assert!(err.code == Errc::InvalidArgument && err.msg.starts_with(&format!("`composer_glow.{key}` ")), "{text}: {err:?}");
    }
}

#[test]
fn tailscale_settings_preserve_legacy_opt_in_and_explicit_overrides() {
    let defaults = decode("version = 1").network.effective_tailscale();
    assert_eq!(defaults.mode, TailscaleMode::Off);
    assert!(defaults.ssh_routing);

    let legacy = "version = 1\n[network.discovery]\ntailscale = true\n";
    assert_eq!(decode(legacy).network.effective_tailscale().mode, TailscaleMode::System);
    let explicit = decode(&format!("{legacy}[network.tailscale]\nmode = 'off'\n"));
    assert_eq!(explicit.network.effective_tailscale().mode, TailscaleMode::Off);

    let settings = "version = 1\n[network.tailscale]\nmode = 'builtin'\nhostname = 'omgui-dev'\nssh_routing = false\nx-future = 42\n";
    let (_dir, store) = store_with(settings);
    let config = store.load().unwrap();
    let expected = TailscaleSettings {
        mode: TailscaleMode::Builtin,
        hostname: "omgui-dev".into(),
        ssh_routing: false,
    };
    assert_eq!(config.network.effective_tailscale(), expected);
    store.save(&config).unwrap();
    assert_eq!(load_from_disk(&store).network.effective_tailscale(), expected);
    assert_eq!(raw(&store)["network"]["tailscale"]["x-future"].as_integer(), Some(42));
}

#[test]
fn validates_tailscale_hostname() {
    let long_hostname = "a".repeat(64);
    let max_hostname = "a".repeat(63);
    let doc = |value: &str| format!("version = 1\n[network.tailscale]\nhostname = '{value}'");
    for value in [max_hostname.as_str(), ""] {
        assert_eq!(decode(&doc(value)).network.effective_tailscale().hostname, value);
    }
    for value in ["-bad", "bad-", "bad host", long_hostname.as_str()] {
        let err = ConfigStore::decode(doc(value).as_bytes()).unwrap_err();
        assert!(err.code == Errc::InvalidArgument && err.msg.starts_with("`network.tailscale.hostname` "), "{value:?}: {err:?}");
    }
}
