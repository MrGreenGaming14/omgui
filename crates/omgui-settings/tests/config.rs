use omgui_account_api::McpTransport;
use omgui_core_api::DecisionKind;
use omgui_settings::app::{BusySendMode, CHAT_TEXT_SIZE_DEFAULT, Config, ConfigStore, Relay, UpdateChannel};
use omgui_settings_api::theme::ThemeRef;
use omgui_settings_api::{TailscaleMode, TailscaleSettings};
use omgui_settings::app::{ComposerGlowPalette, ComposerGlowSettings, ComposerGlowSource};
use omgui_util_api::error::Errc;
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
    assert_eq!((c.legacy_theme.as_ref().unwrap().theme.as_str(), c.project_tabs, c.harness.executable("omp")), ("dark", true, Some(Path::new("/opt/omp/bin/omp"))));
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

    let (_dir, store) = store_with("version = 1\n[remote_hosts.box]\nhost = \"box\"\n");
    let c = store.load().unwrap();
    assert!((c.network.port, &c.network.relay, c.harness.default.as_str(), c.legacy_theme.as_ref().is_none()) == (31415, &Relay::Default, "omp", true));
    assert!(c.remote_hosts["box"].read_only);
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
    let rows = raw(&store)["interop"]["harness"].as_table().unwrap().clone();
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
    assert!(edited.get("theme").is_none(), "the legacy theme never survives a save:\n{edited}");
    store.save(&load_from_disk(&store)).unwrap();
    assert_eq!(raw(&store), edited);
}

#[test]
fn refused_files_name_the_key_and_are_left_alone() {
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
        ("chat_text_size = \"big\"", "chat_text_size"),
        ("version = -1", "version"),
    ];
    for (snippet, key) in invalid {
        let text = if snippet.starts_with("version") { format!("{snippet}\n") } else { format!("version = 1\n{snippet}\n") };
        let err = store_with(&text).1.load().unwrap_err();
        assert!(err.code == Errc::InvalidArgument && err.message.starts_with(&format!("`{key}` ")), "{text}: {err:?}");
    }
    for (text, code) in [("theme = \"dark\"\n", Errc::InvalidArgument), ("version = 1\n[network\n", Errc::Parse), ("version = 99\n", Errc::Unsupported), ("version = 0\n", Errc::Unsupported)] {
        assert_eq!(store_with(text).1.load().unwrap_err().code, code, "{text}");
    }
    let (_dir, store) = store_with(FULL);
    assert!(store.edit(|c| c.network.port = 0).unwrap_err().message.starts_with("`network.port` "));
    assert_eq!(fs::read_to_string(store.path()).unwrap(), FULL);
}

#[test]
fn saved_files_hold_only_what_is_set() {
    let cases = [
        ("", "version = 1", true),
        ("", "profile = \"default\"", true),
        ("", "theme", false),
        ("", "project_tabs", false),
        ("", "github_token", false),
        ("[theme]\nname = \"nord\"\naccent = \"#88c0d0\"", "theme", false),
        ("[network]\nrelay = \"off\"", "relay = \"off\"", true),
        ("[surfaces]\nbrowser_capture = \"virtual-display\"", "browser_capture = \"virtual-display\"", true),
        ("[mcp_servers.s]\ncommand = \"a\"", "args", false),
    ];
    for (snippet, needle, present) in cases {
        let (_dir, store) = store_with(&format!("version = 1\n{snippet}\n"));
        let c = store.load().unwrap();
        store.save(&c).unwrap();
        let saved = fs::read_to_string(store.path()).unwrap();
        assert_eq!(saved.contains(needle), present, "{needle:?} after loading {snippet:?}:\n{saved}");
        let mut after_save = c.clone();
        after_save.legacy_theme = None;
        assert_eq!(load_from_disk(&store), after_save);
    }
}

#[test]
fn edits_save_only_changes_and_loads_see_external_edits() {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigStore::in_dir(dir.path());
    assert!(!store.edit(|c| c.project_tabs).unwrap() && !store.path().exists(), "an edit that changes nothing doesn't save");
    store.edit(|c| c.pinned.insert("s1".into())).unwrap();
    assert!(store.stamp().is_some(), "the edit saved");
    let names: Vec<_> = fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(names, [store.path()], "no temp files are left");
    let saved = fs::read_to_string(store.path()).unwrap();
    fs::write(store.path(), format!("version = 1\ntheme = \"light\"\n# {}\n", "x".repeat(saved.len()))).unwrap();
    assert_eq!(store.load().unwrap().legacy_theme.as_ref().unwrap().theme, ThemeRef("light".into()));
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
        assert!(store.load().unwrap().legacy_theme.is_none());
    }
}

#[test]
fn profile_and_approved_scripts_round_trip() {
    let (_dir, store) = store_with("version = 1\n");
    store.edit(|c| {
        c.profile = "second".into();
        c.approved_scripts.insert("x.rhai".into());
    }).unwrap();
    let c = store.load().unwrap();
    assert_eq!((c.profile.as_str(), c.approved_scripts.iter().next().map(String::as_str)), ("second", Some("x.rhai")));
    let saved = raw(&store);
    assert_eq!((saved["profile"].as_str(), saved["approved_scripts"].as_array().map(|a| a.len())), (Some("second"), Some(1)));
}

#[test]
fn chat_line_length_defaults_to_theme_and_is_not_saved() {
    assert_eq!(Config::default().chat_line_length, None);
    let (_dir, store) = store_with("version = 1\n");
    let c = store.load().unwrap();
    assert_eq!(c.chat_line_length, None);
    store.save(&c).unwrap();
    assert!(!fs::read_to_string(store.path()).unwrap().contains("chat_line_length"));
}

#[test]
fn chat_line_length_accepts_bounds_and_round_trips() {
    for length in [20, 120, 240, 241, 480] {
        let (_dir, store) = store_with(&format!("version = 1\nchat_line_length = {length}\n"));
        let c = store.load().unwrap();
        assert_eq!(c.chat_line_length, Some(length));
        store.save(&c).unwrap();
        assert_eq!(raw(&store)["chat_line_length"].as_integer(), Some(i64::from(length)));
        assert_eq!(load_from_disk(&store), c);
    }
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
fn chat_line_length_refuses_out_of_range_values() {
    for bad in [19, 481, -5] {
        let err = store_with(&format!("version = 1\nchat_line_length = {bad}\n")).1.load().unwrap_err();
        assert!(err.code == Errc::InvalidArgument && err.message.starts_with("`chat_line_length` "), "chat_line_length = {bad}: {err:?}");
    }
}

#[test]
fn chat_text_size_defaults_to_100_and_the_default_is_not_saved() {
    assert_eq!(Config::default().chat_text_size, CHAT_TEXT_SIZE_DEFAULT);
    for text in ["version = 1\n", "version = 1\nchat_text_size = 100\n"] {
        let (_dir, store) = store_with(text);
        let c = store.load().unwrap();
        assert_eq!(c.chat_text_size, 100, "{text}");
        store.save(&c).unwrap();
        assert!(!raw(&store).contains_key("chat_text_size"), "{text}");
    }
}

#[test]
fn chat_text_size_accepts_steps_and_resets_independently_of_other_appearance() {
    let (_dir, store) = store_with("version = 1\nprofile = \"second\"\nreduce_motion = true\nchat_line_length = 90\n");
    for size in [80, 150, 200] {
        store.edit(|c| c.chat_text_size = size).unwrap();
        assert_eq!(raw(&store)["chat_text_size"].as_integer(), Some(i64::from(size)));
        assert_eq!(load_from_disk(&store).chat_text_size, size);
    }
    store.edit(|c| c.chat_text_size = CHAT_TEXT_SIZE_DEFAULT).unwrap();
    let saved = raw(&store);
    assert!(!saved.contains_key("chat_text_size"));
    let c = load_from_disk(&store);
    assert_eq!((c.chat_text_size, c.profile.as_str(), c.reduce_motion, c.chat_line_length), (100, "second", Some(true), Some(90)));
}

#[test]
fn chat_text_size_refuses_values_off_the_step_or_out_of_range() {
    for bad in [70, 85, 199, 210, 0, -10] {
        let text = format!("version = 1\nchat_text_size = {bad}\n");
        let err = store_with(&text).1.load().unwrap_err();
        assert!(err.code == Errc::InvalidArgument && err.message.starts_with("`chat_text_size` "), "{text}: {err:?}");
    }
    let (_dir, store) = store_with("version = 1\nchat_text_size = 120\n");
    assert!(store.edit(|c| c.chat_text_size = 125).unwrap_err().message.starts_with("`chat_text_size` "));
    assert_eq!(fs::read_to_string(store.path()).unwrap(), "version = 1\nchat_text_size = 120\n");
}

#[test]
fn composer_glow_defaults_partial_config_and_reset_preserve_other_settings() {
    let (_dir, store) = store_with("version = 1\nchat_text_size = 120\n");
    let defaults = load_from_disk(&store).composer_glow;
    assert_eq!(defaults, ComposerGlowSettings {
        enabled: true, working: true, voice: true, waiting: false,
        palette: ComposerGlowPalette::Sunset, source: ComposerGlowSource::Both,
        colors: ["#c39aff", "#46e2d0", "#ffa15e"].map(String::from),
    });
    store.edit(|c| c.composer_glow.palette = ComposerGlowPalette::Lime).unwrap();
    assert_eq!(raw(&store)["composer_glow"]["palette"].as_str(), Some("lime"));
    store.edit(|c| c.composer_glow = defaults.clone()).unwrap();
    assert!(!raw(&store).contains_key("composer_glow"));
    assert_eq!(load_from_disk(&store).chat_text_size, 120);

    let (_dir, store) = store_with("version = 1\n[composer_glow]\nsource = 'speech'\nfuture = 42\n");
    assert_eq!(load_from_disk(&store).composer_glow, ComposerGlowSettings {
        source: ComposerGlowSource::Speech, ..defaults
    });
    store.edit(|c| c.composer_glow = ComposerGlowSettings::default()).unwrap();
    assert_eq!(raw(&store)["composer_glow"]["future"].as_integer(), Some(42));
}

#[test]
fn composer_glow_rejects_invalid_colors_and_unknown_choices() {
    for bad in ["palette = 'rainbow'", "source = 'output'", "colors = ['#123456']",
        "colors = ['#abcdef', '1234567', '#ffffff']", "colors = ['#abcdef', '#ffffff', '#12345g']"] {
        let (_dir, store) = store_with(&format!("version = 1\n[composer_glow]\n{bad}\n"));
        let err = store.load().unwrap_err();
        assert!(err.code == Errc::InvalidArgument && err.message.contains("composer_glow"), "{bad}: {err:?}");
    }
    let (_dir, store) = store_with("version = 1\n");
    assert!(store.edit(|c| c.composer_glow.colors[0] = "#fff".into()).is_err());
    assert_eq!(fs::read_to_string(store.path()).unwrap(), "version = 1\n");
}

#[test]
fn expand_chat_activity_defaults_to_false_and_is_not_saved() {
    assert!(!Config::default().expand_chat_activity);
    for text in ["version = 1\n", "version = 1\nexpand_chat_activity = false\n"] {
        let (_dir, store) = store_with(text);
        let c = store.load().unwrap();
        assert!(!c.expand_chat_activity, "{text}");
        store.save(&c).unwrap();
        assert!(!fs::read_to_string(store.path()).unwrap().contains("expand_chat_activity"));
        assert_eq!(load_from_disk(&store), c);
    }
}

#[test]
fn expand_chat_activity_true_round_trips() {
    let (_dir, store) = store_with("version = 1\nexpand_chat_activity = true\n");
    let c = store.load().unwrap();
    assert!(c.expand_chat_activity);
    store.save(&c).unwrap();
    assert_eq!(raw(&store)["expand_chat_activity"].as_bool(), Some(true));
    assert!(load_from_disk(&store).expand_chat_activity);
}

#[test]
fn tailscale_settings_preserve_legacy_opt_in_and_explicit_overrides() {
    let defaults = Config::default().network.effective_tailscale();
    assert_eq!(defaults.mode, TailscaleMode::Off);
    assert!(defaults.ssh_routing);

    let legacy = "version = 1\n[network.discovery]\ntailscale = true\n";
    let (_dir, store) = store_with(legacy);
    assert_eq!(store.load().unwrap().network.effective_tailscale().mode, TailscaleMode::System);
    let (_dir, store) = store_with(&format!("{legacy}[network.tailscale]\nmode = 'off'\n"));
    assert_eq!(store.load().unwrap().network.effective_tailscale().mode, TailscaleMode::Off);

    let settings = "version = 1\n[network.tailscale]\nmode = 'builtin'\nhostname = 'omgui-dev'\nssh_routing = false\nx-future = 42\n";
    let (_dir, store) = store_with(settings);
    let config = store.load().unwrap();
    let expected = TailscaleSettings { mode: TailscaleMode::Builtin, hostname: "omgui-dev".into(), ssh_routing: false };
    assert_eq!(config.network.effective_tailscale(), expected);
    store.save(&config).unwrap();
    assert_eq!(load_from_disk(&store).network.effective_tailscale(), expected);
    assert_eq!(raw(&store)["network"]["tailscale"]["x-future"].as_integer(), Some(42));
}

#[test]
fn validates_tailscale_hostname() {
    let long_hostname = "a".repeat(64);
    let max_hostname = "a".repeat(63);
    for (key, value, valid) in [
        ("hostname", "-bad", false),
        ("hostname", "bad-", false),
        ("hostname", "bad host", false),
        ("hostname", long_hostname.as_str(), false),
        ("hostname", max_hostname.as_str(), true),
        ("hostname", "omgui-dev", true),
        ("hostname", "", true),
    ] {
        let (_dir, store) = store_with(&format!("version = 1\n[network.tailscale]\n{key} = '{value}'\n"));
        let result = store.load();
        if valid {
            result.unwrap();
        } else {
            let err = result.unwrap_err();
            assert_eq!(err.code, Errc::InvalidArgument);
            assert!(err.message.starts_with(&format!("`network.tailscale.{key}` ")));
        }
    }
}
