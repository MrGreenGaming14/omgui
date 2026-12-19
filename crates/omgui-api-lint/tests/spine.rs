use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn package(root: &Path, name: &str, manifest: &str, source: &str) {
    let dir = root.join(name);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("Cargo.toml"), format!("[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2024'\n{manifest}\n")).unwrap();
    fs::write(dir.join("src/lib.rs"), source).unwrap();
}

fn workspace() -> TempDir {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("Cargo.toml"), "[workspace]\nmembers = ['*']\nresolver = '3'\n").unwrap();
    root
}

fn lint(root: &Path, success: bool) -> (String, String) {
    let result = Command::new(env!("CARGO_BIN_EXE_omgui-api-lint")).current_dir(root).output().unwrap();
    let errors = String::from_utf8(result.stderr).unwrap().replace('\\', "/");
    assert_eq!(result.status.success(), success, "{errors}");
    (String::from_utf8(result.stdout).unwrap(), errors)
}

#[test]
fn declarations_and_local_exports_pass_and_only_implementation_edges_are_reported() {
    let temp = workspace();
    let root = temp.path();
    package(root, "omgui-util-api", "", "pub struct Id(pub u64);");
    package(root, "omgui-data-api", "[dependencies]\nomgui-util-api = {path='../omgui-util-api'}\nserde = {version='1', features=['derive']}", r#"
use serde::{Deserialize, Serialize};
pub(crate) use omgui_util_api::Id;
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub enum State { Ready, Busy }
pub const ZERO: Id = Id(0);
mod data { pub struct Record; }
pub use data::Record;
pub use crate::{State as Status, data::Record as Row};
pub type Rows = Vec<Record>;
pub trait Reader { type Error; fn read(&self) -> Result<Rows, Self::Error>; }
"#);
    package(root, "omgui-store", "", "pub fn run() {}");
    let deps = "[dependencies]\nomgui-data-api = {path='../omgui-data-api'}\nstore = {package='omgui-store', path='../omgui-store'}";
    package(root, "omgui-client", deps, "fn open() {}");
    package(root, "omgui-app-node", deps, "fn wire() {}");
    let (summary, _) = lint(root, true);
    assert_eq!(summary, "Implementation edges (report only): 1\nomgui-client -> omgui-store\n");
}

#[test]
fn forbidden_items_report_source_lines_even_in_nested_and_conditional_modules() {
    let temp = workspace();
    let root = temp.path();
    let cases = [
        ("fn free() {}", "free functions"),
        ("impl Record { fn method() {} }", "manual impl"),
        ("impl Clone for Record { fn clone(&self) -> Self { Record } }", "manual impl"),
        ("trait T { fn defaulted() {} }", "default bodies"),
        ("macro_rules! make { () => {} }", "macro_rules!"),
        ("include!(\"other.rs\");", "macro invocations"),
        ("static VALUE: u8 = 0;", "static items"),
        ("unsafe trait Dangerous {}", "unsafe traits"),
        ("trait T { unsafe fn run(); }", "unsafe methods"),
        ("type Handler = unsafe fn();", "unsafe function types"),
        ("const VALUE: u8 = unsafe { 1 };", "unsafe blocks"),
        ("extern crate serde;", "extern items"),
        ("unsafe extern \"C\" { fn external(); }", "extern items"),
        ("type Handler = extern \"C\" fn();", "extern ABI"),
        ("pub use serde as __serde;", "pub use"),
        ("pub use std::fmt::Display;", "pub use"),
        ("pub use {Record, std::fmt::Debug};", "pub use"),
        ("pub use super::super::super::*;", "pub use must re-export a declaration from this crate"),
        ("impl Default for Record { fn default() -> Self { vendor::DEFAULT } }", "type path vendor::DEFAULT is outside this crate and its declared dependencies"),
        ("impl Ord for Record { fn cmp(&self, other: &Self) -> std::cmp::Ordering { compare(self, other) } }", "manual impl method must be one pure expression"),
        ("impl std::fmt::Display for Record { fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { writeln!(f, \"record\") } }", "manual impl method must be one pure expression"),
        ("const SUM: u8 = 1 + 2;", "literal or const constructor"),
        ("const BAD: Option<u8> = Some({ 1 });", "literal or const constructor"),
        ("union Bits { x: u32 }", "only API declarations"),
    ];
    package(root, "omgui-data-api", "", "#[cfg(any())] mod outer { mod nested; }");
    let dir = root.join("omgui-data-api/src/outer");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("nested.rs"), cases.iter().map(|(line, _)| *line).collect::<Vec<_>>().join("\n")).unwrap();
    let (_, errors) = lint(root, false);
    for (index, (_, message)) in cases.iter().enumerate() {
        let prefix = format!("omgui-data-api/src/outer/nested.rs:{}: ", index + 1);
        assert!(errors.lines().any(|line| line.starts_with(&prefix) && line.contains(message)), "missing {prefix}{message} in {errors}");
    }
}

#[test]
fn manifests_reject_build_scripts_proc_macros_and_forbidden_edges() {
    let temp = workspace();
    let root = temp.path();
    package(root, "omgui-util-api", "[dependencies]\nomgui-data-api = {path='../omgui-data-api'}", "");
    package(root, "omgui-store", "", "");
    package(root, "omgui-data-api", "[lib]\nproc-macro = true\n[dependencies]\nserde_json = '1'\n[dev-dependencies]\nrenamed = {package='omgui-store',path='../omgui-store'}", "");
    fs::write(root.join("omgui-data-api/build.rs"), "fn main() {}").unwrap();
    let (_, errors) = lint(root, false);
    for expected in [
        "omgui-data-api/build.rs:1: build.rs is forbidden",
        "omgui-data-api/Cargo.toml:1: proc-macro crates",
        "omgui-data-api: forbidden normal dependency serde_json",
        "omgui-data-api: forbidden dev dependency omgui-store",
        "omgui-util-api: forbidden normal dependency omgui-data-api",
    ] {
        assert!(errors.contains(expected), "missing {expected} in {errors}");
    }
}

const ERROR: &str = "pub struct Error { code: Errc, message: String }\npub enum Errc { Io, Parse }\n";

#[test]
fn pure_vocabulary_impls_can_convert_and_format_declared_types() {
    let temp = workspace();
    let root = temp.path();
    let forms = r#"
use core::{convert::From as Convert, fmt::Display, error::Error as StdError};
use std::io::{Error as IoError, ErrorKind as K};
use serde_json::Error as JsonError;
impl Convert<IoError> for Error {
    fn from(e: IoError) -> Self {
        Self { code: match e.kind() { K::InvalidData | K::UnexpectedEof => Errc::Parse, _ => Errc::Io }, message: e.to_string() }
    }
}
impl From<JsonError> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error { code: match e.classify() { serde_json::error::Category::Io => Errc::Io, _ => Errc::Parse }, message: e.to_string() }
    }
}
impl Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{}", self.message) }
}
impl StdError for Error {}
"#;
    package(root, "omgui-util-api", "[dependencies]\nserde_json = '1'", &format!("{ERROR}{forms}"));
    package(root, "omgui-other-api", "", r#"
use std::str::FromStr;
struct Mode { active: bool }
impl Default for Mode {
    fn default() -> Self { Self { active: false } }
}
impl FromStr for Mode {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s { "active" => Ok(Self { active: true }), _ => Err(()) }
    }
}
struct Message(String);
impl std::fmt::Display for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.0) }
}
"#);
    lint(root, true);
}

#[test]
fn rejects_impure_methods_and_undeclared_types() {
    let temp = workspace();
    let root = temp.path();
    let mut source = String::from(ERROR);
    for table in [
        "match e.kind() { _ if true => Errc::Io }",
        "match e.kind() { _ => compute() }",
        "match e.kind() { _ => { Errc::Io } }",
        "match e.kind() { _ => match e.kind() { _ => Errc::Io } }",
        "match other.kind() { _ => Errc::Io }",
        "if e.is_io() { Errc::Io } else { Errc::Parse }",
        "loop {}",
        "|| Errc::Io",
        "e.kind()?",
        "Other::compute()",
        "unsafe { Errc::Io }",
        "match e.kind() { v => Errc::Io }",
    ] {
        source.push_str(&format!("impl From<std::io::Error> for Error {{ fn from(e: std::io::Error) -> Self {{ Self {{ code: {table}, message: e.to_string() }} }} }}\n"));
    }
    for item in [
        "impl From<std::io::Error> for Error { fn from(e: std::io::Error) -> Self { let code = Errc::Io; Self { code, message: e.to_string() } } }",
        "impl std::fmt::Display for Error { fn fmt(&self, f: &mut std::fmt::Formatter) { write!(f, \"{}\", compute()) } }",
        "impl From<std::io::Error> for Error { fn from(e: std::io::Error) -> Self { log(); Self { code: Errc::Io, message: e.to_string() } } }",
        "impl From<std::io::Error> for Error { fn from(e: std::io::Error) -> Self { Self { code: Errc::Io, message: compute() } } }",
        "impl std::error::Error for Error { fn extra() {} }",
        "impl std::fmt::Display for Error { fn fmt() { write!(f, \"x\") } fn extra() {} }",
        "impl std::fmt::Display for Error { fn fmt() { writeln!(f, \"x\") } }",
        "impl other::error::Error for Error {}",
    ] {
        source.push_str(item);
        source.push('\n');
    }
    package(root, "omgui-util-api", "", &source);
    package(root, "omgui-data-api", "", "use third_party::Value as External;\npub struct Data(External);\npub trait Read { fn read() -> vendor::Data; }\nimpl From<serde_json::Error> for Data { fn from(_: serde_json::Error) -> Self { Self } }");
    let (_, errors) = lint(root, false);
    for name in ["third_party::Value", "vendor::Data", "serde_json::Error"] {
        assert!(errors.contains(&format!("type path {name} is outside")), "{errors}");
    }
    for line in ERROR.lines().count() + 1..=source.lines().count() {
        let expected = format!("omgui-util-api/src/lib.rs:{line}: manual impl");
        assert!(errors.contains(&expected), "missing {expected} in {errors}");
    }
}
