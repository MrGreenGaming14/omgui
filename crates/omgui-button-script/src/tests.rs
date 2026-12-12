//! Pure compile/action-collection acceptance tests (#488).

use std::fs;
use std::path::{Path, PathBuf};

use omgui_settings::app::Button;
use tempfile::tempdir;

use super::{Action, Context, Program, compile};

fn button(id: &str) -> Button {
    Button {
        id: id.to_string(),
        label: id.to_string(),
        icon: None,
        tooltip: None,
        keys: None,
        icon_only: false,
        steps: Vec::new(),
        script: None,
        file: None,
    }
}

fn steps_button(steps: &[&str]) -> Button {
    Button { steps: steps.iter().map(|s| s.to_string()).collect(), ..button("t") }
}

fn script_button(src: &str) -> Button {
    Button { script: Some(src.into()), ..button("script") }
}

fn file_button(file: impl Into<PathBuf>) -> Button {
    Button { file: Some(file.into()), ..button("f") }
}

fn ctx() -> Context {
    Context {
        session: None,
        busy: false,
        project: None,
        cwd: "/work".into(),
        profile: "dev".into(),
        theme: "dark".into(),
        tiles: vec!["a".into(), "b".into()],
        draft: "draft".into(),
    }
}

fn script_program(src: &str) -> Program {
    compile(&script_button(src), Path::new("/nowhere")).expect("compiles")
}

fn run_script(src: &str) -> Vec<Action> {
    script_program(src).actions(ctx()).expect("collects")
}

fn write_script(dir: &Path, rel: &str, src: &str) {
    let path = dir.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, src).unwrap();
}

#[test]
fn steps_map_to_actions() {
    use Action::*;
    let cases: &[(&[&str], &[Action])] = &[
        (&["session.new", "prompt: hi", "shell: true"],
         &[Command("session.new".into()), Prompt("hi".into()), Shell("true".into())]),
        (&["prompt: hi", "insert: x", "shell: ls", "open: t1", "close: t2", "focus: t3",
           "theme: dark", "profile: dev", "notify: n", "copy: c", "set: text.body=15",
           "foo: bar", "session.new"],
         &[Prompt("hi".into()), Insert("x".into()), Shell("ls".into()), Open("t1".into()),
           Close("t2".into()), Focus("t3".into()), Theme("dark".into()), Profile("dev".into()),
           Notify("n".into()), Copy("c".into()), Set("text.body".into(), "15".into()),
           Command("foo: bar".into()), Command("session.new".into())]),
        (&["set: a = b", "set: k=", "set: x=y=z"],
         &[Set("a".into(), "b".into()), Set("k".into(), "".into()), Set("x".into(), "y=z".into())]),
        (&["notbutton.foo", "Button.foo"],
         &[Command("notbutton.foo".into()), Command("Button.foo".into())]),
    ];
    for (steps, expected) in cases {
        let program = compile(&steps_button(steps), Path::new("/nowhere")).expect("compiles");
        assert!(matches!(&program, Program::Steps { .. }));
        assert_eq!(program.actions(ctx()).unwrap().as_slice(), *expected);
    }
}

#[test]
fn steps_rejections() {
    for step in ["set: x", "set:", "set: =v", "set:  = 1", "button.foo", " button.foo ", "button.", "button.Other", "button.a:b"] {
        assert!(compile(&steps_button(&[step]), Path::new("/nowhere")).is_err(), "{step:?} must fail");
    }
}

#[test]
fn steps_action_cap_and_idempotence() {
    let program = compile(&steps_button(&["prompt: hi"; 64]), Path::new("/nowhere")).expect("64 steps are allowed");
    let actions = program.actions(ctx()).unwrap();
    assert_eq!(actions, vec![Action::Prompt("hi".into()); 64]);

    assert_eq!(compile(&steps_button(&["notify: overflow"; 65]), Path::new("/nowhere")).unwrap_err(), "too many actions");
    assert_eq!(program.actions(ctx()).unwrap(), actions);
    let mut overflow = actions;
    overflow.push(Action::Notify("overflow".into()));
    assert_eq!(Program::Steps { actions: overflow, digest: String::new() }.actions(ctx()).unwrap_err(), "too many actions");
}

const SESSION_SCRIPT: &str = r#"if ctx.session == () { run("session.new") } prompt("hi")"#;

#[test]
fn script_actions_table() {
    use Action::*;
    let cases: &[(&str, &[Action])] = &[
        (SESSION_SCRIPT, &[Command("session.new".into()), Prompt("hi".into())]),
        (r#"if ctx.session == () { run("session.new") }
if ctx.project == () { notify("no-project") }
if ctx.busy { notify("busy") }
notify(ctx.cwd); notify(ctx.profile); notify(ctx.theme); notify(ctx.draft);
if ctx.tiles.len() >= 2 { notify("many-tiles") }"#,
         &[Command("session.new".into()), Notify("no-project".into()), Notify("/work".into()),
           Notify("dev".into()), Notify("dark".into()), Notify("draft".into()), Notify("many-tiles".into())]),
        (r#"run("palette.toggle"); prompt("hi"); insert("!"); shell("echo x"); open("term");
close("tab1"); focus("tab2"); theme("light"); profile("prod"); set("app.font","14");
notify("n"); copy("sel")"#,
         &[Command("palette.toggle".into()), Prompt("hi".into()), Insert("!".into()), Shell("echo x".into()),
           Open("term".into()), Close("tab1".into()), Focus("tab2".into()), Theme("light".into()),
           Profile("prod".into()), Set("app.font".into(), "14".into()), Notify("n".into()), Copy("sel".into())]),
        (r#"print("hello")"#, &[Notify("hello".into())]),
        (r#"debug("noise"); prompt("hi")"#, &[Prompt("hi".into())]),
    ];
    for (src, expected) in cases {
        assert_eq!(run_script(src).as_slice(), *expected);
    }

    // With a session, the `session.new` branch is skipped.
    let mut c = ctx();
    c.session = Some("s5".into());
    let actions = script_program(SESSION_SCRIPT).actions(c).expect("collects");
    assert_eq!(actions, [Prompt("hi".into())]);
}


#[test]
fn script_runs_rejected() {
    for (src, fragment) in [
        (r#"ctx = ()"#, None),
        (r#"ctx.session = "x""#, None),
        (r#"ctx.nope = 1"#, None),
        (r#"ctx.tiles = []"#, None),
        (r#"let x = ctx.nope"#, None),
        (r#"run("button.foo")"#, Some("nested button")),
        (r#"prompt("before"); try { run("button." + ctx.profile + ":suffix") } catch {} prompt("after")"#, Some("nested button")),
    ] {
        let err = script_program(src).actions(ctx()).expect_err("script run must fail");
        if let Some(fragment) = fragment {
            assert!(err.contains(fragment), "unexpected error: {err}");
        }
    }
}

#[test]
fn script_loop_hits_operations_limit_quickly() {
    let program = script_program("loop {}");
    let started = std::time::Instant::now();
    let err = program.actions(ctx()).expect_err("loop must exceed operations limit");
    assert!(err.to_lowercase().contains("operation"), "unexpected error: {err}");
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "limit must be hit quickly");
}

#[test]
fn script_import_is_compile_error() {
    let err = compile(&script_button(r#"import "x"; prompt("hi")"#), Path::new("/nowhere")).expect_err("import must fail");
    assert!(err.contains("import"), "unexpected error: {err}");
}

#[test]
fn script_source_lines_in_errors() {
    let src = "\n\nprompt(\"private draft\");\nsideline(\"x\")";
    let err = script_program(src).actions(ctx()).expect_err("unknown function must fail the run");
    assert!(err.contains("sideline"), "{err}");
    assert!(err.ends_with(" (line 4)"), "{err}");
    assert!(!err.contains("private draft"), "{err}");

    let src = "\n\nprompt(\"private draft\") unknown(\"x\")";
    let err = compile(&script_button(src), Path::new("/nowhere")).expect_err("missing semicolon");
    assert!(err.ends_with(" (line 3)"), "{err}");
    assert!(!err.contains("private draft"), "{err}");
}

#[test]
fn script_caps_and_overflow_poison() {
    assert_eq!(run_script(&"prompt(\"a\");".repeat(64)).len(), 64);

    let caught = "prompt(\"a\");".repeat(64) + r#"try { prompt("overflow") } catch {}"#;
    for src in ["prompt(\"a\");".repeat(65), "print(\"a\");".repeat(65), caught] {
        let err = script_program(&src).actions(ctx()).expect_err("overflow must poison the run");
        assert!(err.contains("too many actions"), "unexpected error: {err}");
    }
}

#[test]
fn file_mode_compiles_existing_script() {
    let tmp = tempdir().unwrap();
    let profile = tmp.path().join("profile");
    write_script(&profile, "scripts/greet.rhai", r#"prompt("hi")"#);
    write_script(&profile, "scripts/sub/deep.rhai", r#"notify("deep")"#);

    let greet = compile(&file_button("greet.rhai"), &profile).expect("compiles");
    assert!(matches!(&greet, Program::Script { .. }));
    assert_eq!(greet.actions(ctx()).unwrap(), [Action::Prompt("hi".into())]);

    let deep = compile(&file_button("sub/deep.rhai"), &profile).expect("compiles");
    assert_eq!(deep.actions(ctx()).unwrap(), [Action::Notify("deep".into())]);
}

#[test]
fn file_mode_errors_are_formatted_with_line() {
    let tmp = tempdir().unwrap();
    let profile = tmp.path().join("profile");
    write_script(&profile, "scripts/bad.rhai", r#"prompt("hi") unknown("x")"#);

    let err = compile(&file_button("bad.rhai"), &profile).expect_err("bad file must fail to compile");
    assert!(err.ends_with(" (line 1)"), "expected line info, got: {err}");
}

#[test]
fn file_path_traversal_rejected() {
    let tmp = tempdir().unwrap();
    let profile = tmp.path().join("profile");
    write_script(&profile, "scripts/ok.rhai", "prompt(\"hi\")");
    fs::write(tmp.path().join("evil.rhai"), "prompt(\"evil\")").unwrap();

    let outside = tmp.path().join("evil.rhai");
    let cases: Vec<PathBuf> = vec![
        // absolute path
        if cfg!(windows) { PathBuf::from(r"C:\evil.rhai") } else { PathBuf::from("/evil.rhai") },
        PathBuf::from("../evil.rhai"),
        PathBuf::from("sub/../../evil.rhai"),
        PathBuf::from("./ok.rhai"),
        PathBuf::from("sub/../ok.rhai"),
        PathBuf::from(""),
        PathBuf::from("nope.rhai"), // missing file
        outside.clone(),             // absolute, outside the profile
    ];
    for file in cases {
        assert!(
            compile(&file_button(file.clone()), &profile).is_err(),
            "path must be rejected: {}",
            file.display()
        );
    }
}

#[cfg(unix)]
#[test]
fn script_paths_reject_symlinks() {
    use std::os::unix::fs::symlink;

    let tmp = tempdir().unwrap();
    let profile = tmp.path().join("profile");
    write_script(&profile, "scripts/sub/real.rhai", r#"prompt("ok")"#);
    write_script(&profile, "other/real.rhai", r#"prompt("outside scripts")"#);
    write_script(tmp.path(), "real.rhai", r#"prompt("outside profile")"#);

    let scripts = profile.join("scripts");
    symlink(tmp.path().join("real.rhai"), scripts.join("escape.rhai")).unwrap();
    symlink(profile.join("other/real.rhai"), scripts.join("outside.rhai")).unwrap();
    symlink(scripts.join("sub/real.rhai"), scripts.join("alias.rhai")).unwrap();
    symlink(scripts.join("sub"), scripts.join("alias-dir")).unwrap();

    let linked_profile = tmp.path().join("linked-profile");
    fs::create_dir(&linked_profile).unwrap();
    symlink(&scripts, linked_profile.join("scripts")).unwrap();

    for (dir, file) in [
        (&profile, "escape.rhai"),
        (&profile, "outside.rhai"),
        (&profile, "alias.rhai"),
        (&profile, "alias-dir/real.rhai"),
        (&linked_profile, "sub/real.rhai"),
    ] {
        let err = compile(&file_button(file), dir).expect_err("symlink must be rejected");
        assert!(err.contains("symlink"), "{err}");
    }
}

#[test]
fn compile_requires_exactly_one_source() {
    let tmp = tempdir().unwrap();
    let profile = tmp.path().join("profile");
    write_script(&profile, "scripts/x.rhai", "prompt(\"hi\")");

    // None set: empty/whitespace-only scripts count as absent.
    let err = compile(&button("t"), &profile).expect_err("no source must fail");
    assert!(err.contains("exactly one"), "unexpected error: {err}");
    for b in [script_button(""), script_button("   ")] {
        assert!(compile(&b, &profile).is_err());
    }

    // Two sources set.
    let mut b = steps_button(&["x"]);
    b.script = Some(r#"prompt("hi")"#.into());
    let mut c = steps_button(&["x"]);
    c.file = Some("x.rhai".into());
    let mut d = script_button(r#"prompt("hi")"#);
    d.file = Some("x.rhai".into());
    for b in [b, c, d] {
        let err = compile(&b, &profile).expect_err("two sources must fail");
        assert!(err.contains("only one"), "unexpected error: {err}");
    }

    // Each source alone compiles.
    assert!(compile(&steps_button(&["session.new"]), &profile).is_ok());
    assert!(compile(&script_button(r#"prompt("hi")"#), &profile).is_ok());
    assert!(compile(&file_button("x.rhai"), &profile).is_ok());
}

#[test]
fn digest_is_stable_sha256_hex() {
    let program = script_program(r#"prompt("hi")"#);
    let hex = program.digest();
    assert_eq!(hex.len(), 64);
    assert!(hex.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(program.digest(), hex);
    assert_eq!(script_program(r#"prompt("hi")"#).digest(), hex);

    let tmp = tempdir().unwrap();
    let profile = tmp.path().join("profile");
    write_script(&profile, "scripts/x.rhai", r#"prompt("a")"#);
    let first = compile(&file_button("x.rhai"), &profile).expect("compiles");
    write_script(&profile, "scripts/x.rhai", r#"prompt("b")"#);
    let second = compile(&file_button("x.rhai"), &profile).expect("compiles");
    assert_ne!(first.digest(), second.digest());
}

#[test]
fn digest_distinguishes_sources() {
    let src = r#"prompt("hi")"#;
    let inline = script_program(src);
    let steps = compile(&steps_button(&[src]), Path::new("/nowhere")).expect("compiles");
    assert_ne!(inline.digest(), steps.digest());

    let renamed = compile(
        &Button { id: "other".into(), ..script_button(src) },
        Path::new("/nowhere"),
    )
    .expect("compiles");
    assert_ne!(inline.digest(), renamed.digest());

    let tmp = tempdir().unwrap();
    let profile = tmp.path().join("profile");
    write_script(&profile, "scripts/x.rhai", src);
    let file = compile(&file_button("x.rhai"), &profile).expect("compiles");
    assert_ne!(file.digest(), inline.digest());
    assert_ne!(file.digest(), steps.digest());

    let cases: &[(&[&str], &[&str])] = &[
        (&["a\nb", "c"], &["a", "b", "c"]),
        (&["a ", "b"], &["a", " b"]),
        (&["a", "b"], &["b", "a"]),
    ];
    for (left, right) in cases {
        let l = compile(&steps_button(left), Path::new("/nowhere")).expect("compiles");
        let r = compile(&steps_button(right), Path::new("/nowhere")).expect("compiles");
        assert_ne!(l.digest(), r.digest(), "{left:?} vs {right:?}");
    }

    let padded = script_program("  prompt(\"hi\") ");
    let clean = script_program("prompt(\"hi\")");
    assert_ne!(padded.digest(), clean.digest());
}

#[test]
fn actions_use_the_shared_wire_shape() {
    use Action::*;
    let cases: &[(Action, &str)] = &[
        (Command("session.new".into()), r#"{"kind":"command","value":"session.new"}"#),
        (Shell("echo x".into()), r#"{"kind":"shell","value":"echo x"}"#),
        (Set("app.font".into(), "14".into()), r#"{"kind":"set","key":"app.font","value":"14"}"#),
        (Notify("n".into()), r#"{"kind":"notify","value":"n"}"#),
    ];
    for (action, expected) in cases {
        assert_eq!(serde_json::to_string(action).unwrap(), *expected);
    }
}
