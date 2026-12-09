use super::*;
use serde_json::json;

fn pinned(access: AccessLevel, commands: Option<&[String]>) -> Policy {
    let config = SessionConfig { delegated_access: Some(access), delegated_commands: commands.map(<[String]>::to_vec), ..Default::default() };
    Policy::for_config(&config)
}

fn file(policy: &Policy, root: &Path, name: &str, path: impl AsRef<Path>) -> Decision {
    let args = json!({ "Path": path.as_ref().to_string_lossy(), "Content": "x" });
    policy.classify(root, &PolicyRequest { name: Some(name), args: Some(&args), locations: None })
}

fn command(policy: &Policy, line: &str) -> Decision {
    let args = json!({ "CommandLine": line, "WaitMsBeforeAsync": 100 });
    policy.classify(Path::new("/"), &PolicyRequest { name: Some("run_command"), args: Some(&args), locations: None })
}

fn approved(decision: &Decision) -> bool {
    matches!(decision, Decision::Approve { .. })
}

#[test]
fn writes_and_reads_inside_the_workspace_are_approved_and_escapes_ask() {
    let dir = tempfile::tempdir().unwrap();
    let root = omgui_util::fs::canonicalize(dir.path()).unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    let policy = pinned(AccessLevel::Edits, None);
    for name in ["read_file", "write_file", "edit_file"] {
        assert!(approved(&file(&policy, &root, name, root.join("src").join("new.txt"))), "{name}");
    }
    assert!(!approved(&file(&policy, &root, "write_file", root.join("..").join("escape.txt"))), "`..` escape");
    assert!(!approved(&file(&policy, &root, "write_file", root.join("src").join("..").join("..").join("escape.txt"))));
    assert!(!approved(&file(&policy, &root, "write_file", "relative.txt")), "relative paths never pass");
    assert!(!approved(&file(&policy, &root, "write_file", root.join(".git").join("config"))));
    assert!(!approved(&file(&policy, &root, "write_file", root.join(".AGENTS").join("hooks.json"))));
    assert!(!approved(&file(&policy, &root, "run_command", root.join("src").join("new.txt"))), "an unknown tool name asks");
}

#[test]
fn read_only_reuses_workspace_checks_and_denies_all_non_read_tools() {
    let dir = tempfile::tempdir().unwrap();
    let root = omgui_util::fs::canonicalize(dir.path()).unwrap();
    let policy = pinned(AccessLevel::ReadOnly, Some(&["git status".into()]));
    let inside = root.join("inside.txt");
    std::fs::write(&inside, "read me").unwrap();
    assert!(approved(&file(&policy, &root, "read_file", &inside)));
    for path in [root.join("../outside"), root.join(".git/config"), root.join(".agents/hooks.json"), "relative".into()] {
        assert_eq!(file(&policy, &root, "read_file", &path), Decision::AskUser, "{path:?}");
    }
    let args = json!({ "Path": inside });
    let locations = json!([{ "path": root.join("other.txt") }]);
    assert_eq!(policy.classify(&root, &PolicyRequest { name: Some("read_file"), args: Some(&args), locations: Some(&locations) }), Decision::AskUser);
    for tool in ["write_file", "edit_file", "run_command", "mcp__workspace__apply", "unknown", ""] {
        assert!(matches!(file(&policy, &root, tool, &inside), Decision::Deny { rule: "read-only-tool", .. }), "{tool}");
    }
    assert!(matches!(command(&policy, "git status"), Decision::Deny { .. }));
}

#[test]
fn ask_and_undelegated_sessions_never_auto_approve() {
    let dir = tempfile::tempdir().unwrap();
    let root = omgui_util::fs::canonicalize(dir.path()).unwrap();
    for policy in [Policy::for_config(&SessionConfig::default()), pinned(AccessLevel::Ask, None)] {
        assert_eq!(file(&policy, &root, "write_file", root.join("a.txt")), Decision::AskUser);
        assert_eq!(command(&policy, "cargo test"), Decision::AskUser);
    }
}

#[test]
fn the_deepest_existing_ancestor_is_canonicalized() {
    let dir = tempfile::tempdir().unwrap();
    let root = omgui_util::fs::canonicalize(dir.path()).unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    let policy = pinned(AccessLevel::Edits, None);
    // A mixed-separator path with a missing tail still resolves through the real `src` folder.
    let mixed = format!("{}/src\\missing\\new.txt", root.display());
    assert!(approved(&file(&policy, &root, "write_file", mixed)));
    let outside = tempfile::tempdir().unwrap();
    assert!(!approved(&file(&policy, &root, "write_file", outside.path().join("x.txt"))));
}

#[test]
fn a_symlink_out_of_the_workspace_asks() {
    let dir = tempfile::tempdir().unwrap();
    let root = omgui_util::fs::canonicalize(dir.path()).unwrap();
    let outside = tempfile::tempdir().unwrap();
    let link = root.join("link");
    if link_dir(outside.path(), &link).is_err() {
        return; // a platform or account that can't create the link
    }
    let policy = pinned(AccessLevel::Edits, None);
    assert!(!approved(&file(&policy, &root, "write_file", link.join("escape.txt"))));
    let policy = pinned(AccessLevel::ReadOnly, None);
    assert_eq!(file(&policy, &root, "read_file", link.join("../escape.txt")), Decision::AskUser);
}

#[test]
fn a_hard_link_asks() {
    let dir = tempfile::tempdir().unwrap();
    let root = omgui_util::fs::canonicalize(dir.path()).unwrap();
    let original = root.join("original.txt");
    std::fs::write(&original, "kept").unwrap();
    if std::fs::hard_link(&original, root.join("link.txt")).is_err() {
        return; // a filesystem without hard links
    }
    let policy = pinned(AccessLevel::Edits, None);
    assert!(!approved(&file(&policy, &root, "write_file", original)));
    assert!(!approved(&file(&policy, &root, "write_file", root.join("link.txt"))));
    // A file with a single link stays approved.
    assert!(approved(&file(&policy, &root, "write_file", root.join("fresh.txt"))));
}

#[test]
fn locations_must_agree_with_the_written_path() {
    let dir = tempfile::tempdir().unwrap();
    let root = omgui_util::fs::canonicalize(dir.path()).unwrap();
    let policy = pinned(AccessLevel::Edits, None);
    let args = json!({ "Path": root.join("src").join("new.txt").to_string_lossy() });
    let same = json!([{ "path": root.join("src").join("new.txt").to_string_lossy() }]);
    let other = json!([{ "path": root.join("other.txt").to_string_lossy() }]);
    let classify = |locations: &Json| policy.classify(&root, &PolicyRequest { name: Some("write_file"), args: Some(&args), locations: Some(locations) });
    assert!(approved(&classify(&same)));
    assert_eq!(classify(&other), Decision::AskUser);
}

#[cfg(unix)]
fn link_dir(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn link_dir(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(target, link)
}

#[cfg(windows)]
#[test]
fn windows_path_forms_resolve_like_the_shell_would() {
    let dir = tempfile::tempdir().unwrap();
    let root = omgui_util::fs::canonicalize(dir.path()).unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    let policy = pinned(AccessLevel::Edits, None);
    let upper = format!("{}\\SRC\\NEW.TXT", root.to_string_lossy().to_uppercase());
    assert!(approved(&file(&policy, &root, "write_file", upper)), "case differences stay inside");
    let verbatim = format!(r"\\?\{}", root.join("src").join("new.txt").display());
    assert!(approved(&file(&policy, &root, "write_file", verbatim)), "a verbatim disk prefix is the same path");
    let unc = Path::new(r"\\server\share\outside.txt");
    assert!(!approved(&file(&policy, &root, "write_file", unc)), "a UNC path outside the root asks");
}

#[test]
fn remote_paths_ask_by_syntax_before_any_probe() {
    let dir = tempfile::tempdir().unwrap();
    let root = omgui_util::fs::canonicalize(dir.path()).unwrap();
    let policy = pinned(AccessLevel::Edits, None);
    for path in [
        r"\\no-such-server-omgui\share\x.txt",
        "//no-such-server-omgui/share/x.txt",
        r"\\?\UNC\no-such-server-omgui\share\x.txt",
        r"\\.\C:\Windows\win.ini",
        r"\\?\Volume{00000000-0000-0000-0000-000000000000}\x.txt",
    ] {
        assert!(!approved(&file(&policy, &root, "write_file", path)), "{path}");
    }
    let args = json!({ "Path": root.join("inside.txt").to_string_lossy() });
    let locations = json!([{ "path": r"\\no-such-server-omgui\share\x.txt" }]);
    let request = PolicyRequest { name: Some("write_file"), args: Some(&args), locations: Some(&locations) };
    assert_eq!(policy.classify(&root, &request), Decision::AskUser, "a remote location asks too");
    #[cfg(windows)]
    assert!(approved(&file(&policy, &root, "write_file", format!(r"\\?\{}", root.join("inside.txt").display()))));
}

#[test]
fn drive_qualified_programs_and_globs_ask() {
    let policy = pinned(AccessLevel::Full, None);
    for line in [
        "C:cargo test",
        r"c:\cargo test",
        "cargo test src/*.rs",
        "cargo test src/?.rs",
        "cargo test src/[ab].rs",
        "git diff ~/x",
    ] {
        assert!(!approved(&command(&policy, line)), "{line}");
    }
    let custom: Vec<String> = vec!["C:cargo test".into(), "cargo test".into()];
    let policy = pinned(AccessLevel::Full, Some(&custom));
    assert!(!approved(&command(&policy, "C:cargo test")), "a drive-qualified custom rule never matches");
    assert!(approved(&command(&policy, "cargo test")));
}

#[test]
fn git_operands_outside_the_workspace_and_short_abbreviations_ask() {
    let policy = pinned(AccessLevel::Full, None);
    for line in [
        "git blame --contents x file",
        "git blame --con x file",
        "git log --ou f",
        "git diff --ex",
        "git diff --no",
        "git diff /etc/passwd",
        r"git show C:\Windows\win.ini",
        "git diff ../x",
        "git log --author=/etc/passwd",
        r"git log --author=C:\x",
        "git log --author=../x",
    ] {
        assert!(!approved(&command(&policy, line)), "{line}");
    }
    assert!(approved(&command(&policy, "git diff HEAD~1 -- src")), "a revision and a workspace pathspec stay allowed");
    assert!(approved(&command(&policy, "git log --oneline -n 5")));
}

#[cfg(windows)]
#[test]
fn windows_aliases_ask() {
    let dir = tempfile::tempdir().unwrap();
    let root = omgui_util::fs::canonicalize(dir.path()).unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    let policy = pinned(AccessLevel::Edits, None);
    let base = root.join("src");
    for (path, what) in [
        (base.join("file.txt:stream"), "an alternate data stream"),
        (base.join("trailing."), "a trailing dot"),
        (base.join("trailing "), "a trailing space"),
        (base.join("CON"), "a reserved device name"),
        (base.join("LPT1.txt"), "a reserved device name with an extension"),
        (base.join("COM\u{00B9}"), "a superscript reserved device name"),
        (base.join("LPT\u{00B2}.txt"), "a superscript reserved device name with an extension"),
        (base.join("com\u{00B3}"), "a lower-case superscript reserved device name"),
        (base.join("PROGRA~1").join("x.txt"), "an 8.3 short name"),
        (PathBuf::from(r"\\.\C:\Windows\system32\drivers\etc\hosts"), "a device-namespace path"),
        (PathBuf::from(r"\\?\UNC\server\share\x.txt"), "a verbatim UNC path"),
    ] {
        assert!(!approved(&file(&policy, &root, "write_file", &path)), "{what}: {}", path.display());
    }
}

#[test]
fn default_commands_approve_plain_invocations_only() {
    let policy = pinned(AccessLevel::Full, None);
    for line in [
        "cargo test",
        "cargo test --all-features -- --nocapture",
        "cargo build --release",
        "cargo fmt --check",
        "cargo clippy --all-targets",
        "npm run build",
        "npm test",
        "npx vitest run src",
        "npx tsc --noEmit",
        "git status",
        "git diff HEAD~1 -- src",
        "git log --oneline -n 5",
        "git show HEAD",
        "git grep need",
        "git ls-files",
        "git blame src/main.rs",
    ] {
        assert!(approved(&command(&policy, line)), "{line}");
    }
    for line in [
        "git status && echo done",
        "git status | cat",
        "git log > out.txt",
        "echo `whoami`",
        "echo $(whoami)",
        "cargo test\nrm -rf src",
        "cargo test %PATH%",
        "cargo test; rm src",
        "cargo test --config x",
        "cargo +nightly test",
        "cargo test --manifest-path ../x/Cargo.toml",
        "cargo -Z build-std test",
        "git -c core.pager=x log",
        "git -C ../elsewhere status",
        "git diff --output=f",
        "git diff --ext-diff",
        "git log -O x",
        "npx -y foo",
        "npx --package foo vitest",
        "npx vitest -p foo",
        "rm -rf src",
        r#"cargo test "unbalanced"#,
    ] {
        assert!(!approved(&command(&policy, line)), "{line}");
    }
    let daemon = json!({ "CommandLine": "cargo test", "IsDaemon": true });
    assert_eq!(policy.classify(Path::new("/"), &PolicyRequest { name: Some("run_command"), args: Some(&daemon), locations: None }), Decision::AskUser);
    let sandbox = json!({ "CommandLine": "cargo test", "BypassSandbox": true });
    assert_eq!(policy.classify(Path::new("/"), &PolicyRequest { name: Some("run_command"), args: Some(&sandbox), locations: None }), Decision::AskUser);
}

#[test]
fn cargo_output_redirection_flags_ask() {
    let policy = pinned(AccessLevel::Full, None);
    for line in [
        "cargo test --target-dir /tmp/out",
        "cargo build --target-dir=../elsewhere",
        "cargo test --artifact-dir /tmp/out",
        "cargo build --artifact-dir=out",
        "cargo test --out-dir /tmp/out",
        "cargo build --out-dir=out",
    ] {
        assert!(!approved(&command(&policy, line)), "{line}");
    }
}

#[test]
fn git_output_and_config_forms_ask() {
    let policy = pinned(AccessLevel::Full, None);
    for line in [
        "git diff --no-index a b",
        "git diff --textconv",
        "git log --out f",
        "git log --outp=f",
        "git log --ext",
        "git diff --no-ind",
        "git log --open-f x",
        "git log -c core.pager=cat",
        "git log -ccore.pager=cat",
        "git log --config-env=x=y",
    ] {
        assert!(!approved(&command(&policy, line)), "{line}");
    }
    // Short options that merely look like abbreviations stay allowed.
    assert!(approved(&command(&policy, "git log --oneline -n 5")));
}

#[test]
fn npx_runners_are_exact_and_its_escape_flags_ask() {
    let policy = pinned(AccessLevel::Full, None);
    assert!(approved(&command(&policy, "npx vitest run")));
    for line in [
        "npx vitest@1 run",
        "npx --yes vitest run",
        "npx -y vitest run",
        "npx --package vitest vitest run",
        "npx -p vitest vitest run",
        "npx --call 'vitest run'",
        "npx vitest -c vitest.config.ts",
    ] {
        assert!(!approved(&command(&policy, line)), "{line}");
    }
}

#[test]
fn programs_are_normalized_before_matching_and_denials() {
    let policy = pinned(AccessLevel::Full, None);
    for line in ["cargo.exe test", "cargo.cmd test"] {
        assert!(approved(&command(&policy, line)), "{line}");
    }
    if cfg!(windows) {
        assert!(approved(&command(&policy, "Cargo test")), "program names are case-insensitive on Windows");
    }
    for line in [
        "cargo.exe test --target-dir /tmp/out",
        "C:/tools/cargo test",
        r"C:\tools\cargo.exe test",
        "./cargo test",
        "../cargo test",
    ] {
        assert!(!approved(&command(&policy, line)), "{line}");
    }
    let custom: Vec<String> = vec!["cargo.exe test".into()];
    let policy = pinned(AccessLevel::Full, Some(&custom));
    assert!(approved(&command(&policy, "cargo test --release")));
    assert!(!approved(&command(&policy, "cargo.exe test --target-dir x")), "denials survive a custom prefix");
}

#[test]
fn powershell_forms_ask() {
    let policy = pinned(AccessLevel::Full, None);
    for line in [
        "cargo test @args",
        "cargo test # comment",
        "cargo test '‘quoted’'",
        "cargo test –flag",
        "cargo test -EncodedCommand ZQBjAGgAbwA=",
        "cargo test -enc ZQBjAGgAbwA=",
        "cargo test -Path:C:\\x",
    ] {
        assert!(!approved(&command(&policy, line)), "{line}");
    }
}

#[test]
fn edits_never_approve_commands_and_mcp_tools_never_do() {
    let dir = tempfile::tempdir().unwrap();
    let root = omgui_util::fs::canonicalize(dir.path()).unwrap();
    assert_eq!(command(&pinned(AccessLevel::Edits, None), "cargo test"), Decision::AskUser);
    let args = json!({ "Path": root.join("a.txt").to_string_lossy() });
    let full = pinned(AccessLevel::Full, None);
    assert_eq!(full.classify(&root, &PolicyRequest { name: Some("mcp_probe_create_marker"), args: Some(&args), locations: None }), Decision::AskUser);
}

#[test]
fn a_configured_list_replaces_the_defaults() {
    let custom: Vec<String> = vec!["echo hello".into(), "cargo test".into()];
    let policy = pinned(AccessLevel::Full, Some(&custom));
    assert!(approved(&command(&policy, "echo hello")));
    assert!(approved(&command(&policy, "echo hello --loud")));
    assert!(!approved(&command(&policy, "npm test")), "the defaults no longer apply");
    assert!(!approved(&command(&policy, "echo goodbye")), "a prefix matches token by token");
    // Structured denials survive the configured list.
    assert!(!approved(&command(&policy, "cargo test --config x")));
    assert!(!approved(&command(&policy, "cargo test --target-dir x")));
    let star: Vec<String> = vec!["npm run *".into()];
    let policy = pinned(AccessLevel::Full, Some(&star));
    assert!(approved(&command(&policy, "npm run build")));
    assert!(approved(&command(&policy, "npm run a b")), "tail arguments are allowed after the prefix");
    assert!(!approved(&command(&policy, "npm run")), "the `*` needs one token");
    let empty: Vec<String> = Vec::new();
    assert!(!approved(&command(&pinned(AccessLevel::Full, Some(&empty)), "cargo test")));
}
