use loa_contracts::harness::McpTransport;
use loa_core::DecisionKind;
use loa_settings::app::{Config, ConfigStore, Relay, ThemeRef};
use loa_util::error::Errc;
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

/// Reads through a new store, so the answer comes from disk, not the read cache.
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
    assert_eq!((&c.appearance.theme, c.project_tabs, c.harness.executable("omp")), (&ThemeRef("dark".into()), true, Some(Path::new("/opt/omp/bin/omp"))));
    assert_eq!((c.network.port, &c.network.relay, c.network.discovery.mdns), (4242, &Relay::Url("https://relay.example.test".into()), false));
    assert_eq!((c.updater.check_interval(), c.updater.pins["omp"].as_str()), (Duration::from_secs(3600), "19.0.0"));
    assert_eq!((c.unattended.for_kind(DecisionKind::Approval).unwrap().answer.as_str(), c.unattended.for_kind(DecisionKind::Question)), ("deny", None));
    assert!(matches!(&c.mcp_servers["files"].transport, McpTransport::Stdio { args, env, .. } if args.len() == 2 && env["LOG"] == "debug"));
    assert!(matches!(&c.mcp_servers["search"].transport, McpTransport::Http { url, .. } if url.ends_with("/sse")) && !c.mcp_servers["old"].enabled);
    let host = &c.remote_hosts["build"];
    assert_eq!((host.port, host.read_only, host.commands), (Some(2222), false, true));
    let project = c.project("loa");
    assert!(project.token_budget == 12000 && !project.mcp_tool_enabled("files", "delete") && project.mcp_tool_enabled("files", "read"));
    store.save(&c).unwrap();
    assert_eq!(load_from_disk(&store), c);
    assert_eq!(raw(&store), FULL.parse::<toml::Table>().unwrap(), "every key survives a round trip unchanged");

    let (_dir, store) = store_with("version = 1\n[remote_hosts.box]\nhost = \"box\"\n");
    let c = store.load().unwrap();
    assert_eq!((c.network.port, &c.network.relay, c.harness.default.as_str(), c.appearance.theme.as_str()), (31415, &Relay::Default, "omp", ThemeRef::SYSTEM));
    assert!(c.surfaces.video && c.remote_hosts["box"].read_only && c.project("other").digest_role == "smol");
}

#[test]
fn unknown_keys_survive_load_edit_save() {
    let (_dir, store) = store_with(include_str!("fixtures/unknown.toml"));
    store
        .edit(|c| {
            c.appearance.theme = ThemeRef("light".into());
            c.mcp_servers.remove("drop");
        })
        .unwrap();
    let edited = raw(&store);
    assert_eq!((edited["theme"].as_str(), edited["future_flag"].as_bool(), edited["network"]["x-mtu"].as_integer()), (Some("light"), Some(true), Some(1200)));
    assert!(matches!(edited["future_section"]["when"], toml::Value::Datetime(_)));
    assert_eq!((edited["unattended"]["plan"]["escalate_to"].as_str(), edited["mcp_servers"]["keep"]["x-color"].as_str()), (Some("owner"), Some("red")));
    assert_eq!((edited["mcp_servers"].get("drop"), edited["projects"]["p"]["future_digest_mode"].as_str()), (None, Some("dense")));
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
        ("[projects.p]\ntoken_budget = 0", "projects.p.token_budget"),
        ("version = -1", "version"),
    ];
    for (snippet, key) in invalid {
        let text = if snippet.starts_with("version") { format!("{snippet}\n") } else { format!("version = 1\n{snippet}\n") };
        let err = store_with(&text).1.load().unwrap_err();
        assert!(err.code == Errc::InvalidArgument && err.msg.starts_with(&format!("`{key}` ")), "{text}: {err:?}");
    }
    for (text, code) in [("theme = \"dark\"\n", Errc::InvalidArgument), ("version = 1\n[network\n", Errc::Parse), ("version = 99\n", Errc::Unsupported), ("version = 0\n", Errc::Unsupported)] {
        assert_eq!(store_with(text).1.load().unwrap_err().code, code, "{text}");
    }
    let (_dir, store) = store_with(FULL);
    assert!(store.edit(|c| c.network.port = 0).unwrap_err().msg.starts_with("`network.port` "));
    assert_eq!(fs::read_to_string(store.path()).unwrap(), FULL);
}

#[test]
fn saved_files_hold_only_what_is_set() {
    let cases = [
        ("", "version = 1", true),
        ("", "theme = \"system\"", true),
        ("", "project_tabs", false),
        ("", "github_token", false),
        ("[theme]\nname = \"dark\"", "theme = \"dark\"", true),
        ("[theme]\nname = \"nord\"\naccent = \"#88c0d0\"", "accent = \"#88c0d0\"", true),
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
        assert_eq!(load_from_disk(&store), c);
    }
}

#[test]
fn edits_save_only_changes_and_loads_see_external_edits() {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigStore::in_dir(dir.path());
    let saves = store.clone().watch();
    assert!(!store.edit(|c| c.project_tabs).unwrap() && !store.path().exists(), "an edit that changes nothing doesn't save");
    store.edit(|c| c.pinned.insert("s1".into())).unwrap();
    assert_eq!(*saves.borrow(), 1);
    let names: Vec<_> = fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(names, [store.path()], "no temp files are left");
    // A longer file, so the length alone shows the edit.
    let saved = fs::read_to_string(store.path()).unwrap();
    fs::write(store.path(), format!("version = 1\ntheme = \"light\"\n# {}\n", "x".repeat(saved.len()))).unwrap();
    assert_eq!(store.load().unwrap().appearance.theme, ThemeRef("light".into()));
}
