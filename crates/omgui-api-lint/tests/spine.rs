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

fn workspace(edges: &[&str]) -> TempDir {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("Cargo.toml"), "[workspace]\nmembers = ['omgui-*']\nresolver = '3'\n").unwrap();
    let lint = root.path().join("crates/omgui-api-lint");
    fs::create_dir_all(&lint).unwrap();
    let content = if edges.is_empty() { String::new() } else { format!("{}\n", edges.join("\n")) };
    fs::write(lint.join("implementation-edges.txt"), content).unwrap();
    fs::write(lint.join("dev-edges.txt"), "").unwrap();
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
    let temp = workspace(&["omgui-app-node -> omgui-core", "omgui-p2p -> omgui-core", "omgui-session -> omgui-core"]);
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
    package(root, "omgui-core", "", "pub fn run() {}");
    let deps = "[dependencies]\nomgui-data-api = {path='../omgui-data-api'}\nstore = {package='omgui-core', path='../omgui-core'}";
    package(root, "omgui-p2p", deps, "");
    package(root, "omgui-session", deps, "fn open() {}");
    package(root, "omgui-app-node", deps, "fn wire() {}");
    let (summary, _) = lint(root, true);
    assert_eq!(summary, "Implementation edges: 3 (allowed: 3)\nomgui-app-node -> omgui-core\nomgui-p2p -> omgui-core\nomgui-session -> omgui-core\n");
}

#[test]
fn normal_edges_must_match_the_explicit_allowlist_and_cannot_swap() {
    let temp = workspace(&["omgui-harness-omp -> omgui-codec"]);
    let root = temp.path();
    package(root, "omgui-codec", "", "");
    package(root, "omgui-engine", "", "");
    let deps = "[dev-dependencies]\nomgui-codec = {path='../omgui-codec'}\n[build-dependencies]\nomgui-engine = {path='../omgui-engine'}";
    package(root, "omgui-harness-omp", deps, "");
    let (_, errors) = lint(root, false);
    assert!(errors.contains("stale implementation edge: remove omgui-harness-omp -> omgui-codec"), "{errors}");

    package(root, "omgui-harness-omp", "[dependencies]\nomgui-codec = {path='../omgui-codec'}", "");
    lint(root, true);

    package(root, "omgui-harness-omp", "[dependencies]\nomgui-engine = {path='../omgui-engine'}", "");
    let (_, errors) = lint(root, false);
    assert!(errors.contains("unexpected implementation edge: omgui-harness-omp -> omgui-engine"), "{errors}");
    assert!(errors.contains("stale implementation edge: remove omgui-harness-omp -> omgui-codec"), "{errors}");
}

#[test]
fn drivers_and_roots_do_not_make_a_provider_utility_cross_domain() {
    let temp = workspace(&["omgui-app -> omgui-time", "omgui-harness-claude -> omgui-time", "omgui-harness-omp -> omgui-time"]);
    let root = temp.path();
    package(root, "omgui-time", "", "");
    for from in ["omgui-app", "omgui-harness-claude", "omgui-harness-omp"] {
        package(root, from, "[dependencies]\nomgui-time = {path='../omgui-time'}", "");
    }
    package(root, "omgui-jam", "[dev-dependencies]\nomgui-time = {path='../omgui-time'}", "");
    let (_, errors) = lint(root, false);
    assert!(errors.contains("omgui-time: primitive needs normal consumers in at least two domains"), "{errors}");
}

#[test]
fn provider_internals_and_sibling_drivers_cannot_be_allowlisted() {
    for (from, to) in [
        ("omgui-jam", "omgui-engine"),
        ("omgui-p2p", "omgui-codec"),
        ("omgui-node-files", "omgui-rpc"),
        ("omgui-harness-claude", "omgui-harness-codex"),
        ("omgui-engine", "omgui-harness-omp"),
    ] {
        let edge = format!("{from} -> {to}");
        let temp = workspace(&[&edge]);
        let root = temp.path();
        package(root, to, "", "");
        let dep = format!("driver = {{package='{to}',path='../{to}'}}");
        package(root, from, &format!("[dependencies]\n{dep}"), "");
        let (_, errors) = lint(root, false);
        assert!(errors.contains(&format!("{from}/Cargo.toml:1: forbidden boundary edge: {edge}")), "{errors}");

        fs::write(root.join("crates/omgui-api-lint/implementation-edges.txt"), "").unwrap();
        fs::write(root.join("crates/omgui-api-lint/dev-edges.txt"), format!("{edge} # integration fixture\n")).unwrap();
        package(root, from, &format!("[dev-dependencies]\n{dep}"), "");
        let (_, errors) = lint(root, false);
        assert!(errors.contains(&format!("forbidden private dev-edge: {edge}")), "{errors}");
    }
}

#[test]
fn isolated_packages_still_need_a_layer() {
    let temp = workspace(&[]);
    package(temp.path(), "omgui-unknown", "", "");
    package(temp.path(), "omgui-binary", "", "fn main() {}");
    fs::rename(temp.path().join("omgui-binary/src/lib.rs"), temp.path().join("omgui-binary/src/main.rs")).unwrap();
    let (_, errors) = lint(temp.path(), false);
    assert!(errors.contains("unclassified workspace package: omgui-unknown"), "{errors}");
    assert!(errors.contains("unclassified workspace package: omgui-binary"), "{errors}");
}

#[test]
fn an_api_suffix_does_not_reclassify_a_binding_as_a_contract() {
    let temp = workspace(&[]);
    let root = temp.path();
    fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = ['desktop/addon/bindings/*']\nresolver = '3'\n").unwrap();
    package(&root.join("desktop/addon/bindings"), "omgui-unregistered-api", "", "");
    let (_, errors) = lint(root, false);
    assert!(errors.contains("unclassified workspace package: omgui-unregistered-api"), "{errors}");
}

#[test]
fn foreign_implementations_are_forbidden_even_when_allowlisted() {
    for from in ["omgui-jam", "omgui-fs", "omgui-node-sessions"] {
        let edge = format!("{from} -> omgui-updater");
        let temp = workspace(&[&edge]);
        package(temp.path(), "omgui-updater", "", "");
        package(temp.path(), from, "[dependencies]\nupdates = {package='omgui-updater',path='../omgui-updater'}", "");
        let (_, errors) = lint(temp.path(), false);
        assert!(errors.contains(&format!("{from}/Cargo.toml:1: forbidden boundary edge: {edge}")), "{errors}");
    }
}

#[test]
fn binding_build_scripts_cannot_link_other_bindings() {
    let temp = workspace(&["omgui-node-sessions -> omgui-node-files"]);
    package(temp.path(), "omgui-node-files", "", "");
    package(temp.path(), "omgui-node-sessions", "[build-dependencies]\nomgui-node-files = {path='../omgui-node-files'}", "");
    let (_, errors) = lint(temp.path(), false);
    assert!(errors.contains("omgui-node-sessions/Cargo.toml:1: forbidden boundary edge: omgui-node-sessions -> omgui-node-files"), "{errors}");
}

#[test]
fn renamed_dev_dependencies_cannot_hide_the_addon_or_another_domain() {
    let temp = workspace(&[]);
    let root = temp.path();
    package(root, "omgui-app-node", "", "");
    package(root, "omgui-theme", "", "");
    package(root, "omgui-node-sessions", "[dev-dependencies]\nroot = {package='omgui-app-node',path='../omgui-app-node'}\nstyles = {package='omgui-theme',path='../omgui-theme'}", "");
    let (_, errors) = lint(root, false);
    for target in ["omgui-app-node", "omgui-theme"] {
        assert!(errors.contains(&format!("forbidden dev-edge: omgui-node-sessions -> {target}")), "{errors}");
    }
}

#[test]
fn foreign_dev_edges_require_a_separate_current_justification() {
    let temp = workspace(&[]);
    let root = temp.path();
    package(root, "omgui-app", "", "");
    package(root, "omgui-session", "[dev-dependencies]\nomgui-app = {path='../omgui-app'}", "");
    let (_, errors) = lint(root, false);
    assert!(errors.contains("forbidden dev-edge: omgui-session -> omgui-app"), "{errors}");
    fs::write(root.join("crates/omgui-api-lint/dev-edges.txt"), "omgui-session -> omgui-app # \n").unwrap();
    let (_, errors) = lint(root, false);
    assert!(errors.contains("dev-edges must be sorted, unique and justified"), "{errors}");
    fs::write(root.join("crates/omgui-api-lint/dev-edges.txt"), "omgui-session -> omgui-app # integration fixture\n").unwrap();
    lint(root, true);
    package(root, "omgui-session", "", "");
    let (_, errors) = lint(root, false);
    assert!(errors.contains("stale dev-edge: remove omgui-session -> omgui-app"), "{errors}");
}

#[test]
fn forbidden_boundary_edges_are_rejected_even_if_allowlisted() {
    let temp = workspace(&[
        "omgui-harness-claude -> omgui-harness",
        "omgui-node-sessions -> omgui-app",
        "omgui-node-sessions -> omgui-harness",
    ]);
    let root = temp.path();
    package(root, "omgui-app", "", "");
    package(root, "omgui-harness", "", "");
    package(root, "omgui-harness-claude", "[dependencies]\nomgui-harness = {path='../omgui-harness'}", "");
    package(root, "omgui-node-sessions", "[dependencies]\nomgui-app = {path='../omgui-app'}\nomgui-harness = {path='../omgui-harness'}", "");
    let (_, errors) = lint(root, false);
    for expected in [
        "forbidden boundary edge: omgui-harness-claude -> omgui-harness",
        "forbidden boundary edge: omgui-node-sessions -> omgui-app",
        "forbidden boundary edge: omgui-node-sessions -> omgui-harness",
    ] {
        assert!(errors.contains(expected), "missing {expected} in {errors}");
    }
}

#[test]
fn forbidden_items_report_source_lines_even_in_nested_and_conditional_modules() {
    let temp = workspace(&[]);
    let root = temp.path();
    let cases = [
        ("unsafe fn free() {}", "unsafe functions"),
        ("impl Record { unsafe fn method() {} }", "unsafe functions"),
        ("unsafe impl Send for Record {}", "unsafe impls"),
        ("impl Record { fn method() { unsafe {} } }", "unsafe blocks"),
        ("include!(\"other.rs\");", "include! is forbidden"),
        ("static VALUE: u8 = 0;", "static items"),
        ("unsafe trait Dangerous {}", "unsafe traits"),
        ("trait T { unsafe fn run(); }", "unsafe functions"),
        ("type Handler = unsafe fn();", "unsafe function types"),
        ("const VALUE: u8 = unsafe { 1 };", "unsafe blocks"),
        ("extern crate serde;", "extern items"),
        ("unsafe extern \"C\" { fn external(); }", "extern items"),
        ("type Handler = extern \"C\" fn();", "extern ABI"),
        ("pub use serde as __serde;", "pub use"),
        ("pub use std::fmt::Display;", "pub use"),
        ("pub use {Record, std::fmt::Debug};", "pub use"),
        ("pub use super::super::super::*;", "pub use must re-export a declaration from this crate"),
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
    let temp = workspace(&[]);
    let root = temp.path();
    package(root, "omgui-util-api", "[dependencies]\nomgui-data-api = {path='../omgui-data-api'}", "");
    package(root, "omgui-core", "", "");
    package(root, "omgui-data-api", "[lib]\nproc-macro = true\n[dependencies]\nserde_json = '1'\n[dev-dependencies]\nrenamed = {package='omgui-core',path='../omgui-core'}", "");
    fs::write(root.join("omgui-data-api/build.rs"), "fn main() {}").unwrap();
    let (_, errors) = lint(root, false);
    for expected in [
        "omgui-data-api/build.rs:1: build.rs is forbidden",
        "omgui-data-api/Cargo.toml:1: proc-macro crates",
        "omgui-data-api: forbidden normal dependency serde_json",
        "omgui-data-api: forbidden dev dependency omgui-core",
        "omgui-util-api: forbidden normal dependency omgui-data-api",
    ] {
        assert!(errors.contains(expected), "missing {expected} in {errors}");
    }
}

const ERROR: &str = "pub struct Error { code: Errc, message: String }\npub enum Errc { Io, Parse }\n";

#[test]
fn pure_vocabulary_impls_can_convert_and_format_declared_types() {
    let temp = workspace(&[]);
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
fn helpers_constructors_and_extension_traits_need_no_dependencies() {
    let temp = workspace(&[]);
    let root = temp.path();
    package(root, "omgui-data-api", "", r#"
pub struct Error(String);
impl Error {
    pub fn new(message: impl Into<String>) -> Self { Self(message.into()) }
    pub fn message(&self) -> &str { &self.0 }
}
pub fn err(message: &str) -> Error { Error::new(message) }
pub fn fail<T>(message: &str) -> Result<T, Error> { Err(err(message)) }
pub trait Context<T>: Sized {
    fn context(self, label: &str) -> Result<T, Error>;
    fn fallback(self) -> Result<T, Error> { self.context("unknown") }
}
impl<T, E: std::fmt::Display> Context<T> for Result<T, E> {
    fn context(self, label: &str) -> Result<T, Error> {
        let label = label.trim();
        self.map_err(|e| Error::new(format!("{label}: {e}")))
    }
}
"#);
    lint(root, true);
}

#[test]
fn vocabulary_macros_can_generate_types_used_by_inherent_methods() {
    let temp = workspace(&[]);
    package(temp.path(), "omgui-data-api", "", r#"
macro_rules! schema {
    ($name:ident { $($variant:ident => $wire:literal),+ }) => {
        pub enum $name { $($variant),+ }
        impl $name {
            pub fn as_str(&self) -> &'static str {
                match self { $(Self::$variant => $wire),+ }
            }
        }
    };
}
schema! { Kind { Text => "text", Image => "image" } }
pub struct Draft(Vec<Kind>);
impl Draft {
    pub fn insert(&mut self, kind: Kind) { self.0.push(kind); }
}
"#);
    lint(temp.path(), true);
}

#[test]
fn rejects_impure_methods_and_undeclared_types() {
    let temp = workspace(&[]);
    let root = temp.path();
    package(root, "omgui-util-api", "", "struct Error; impl Error { fn run() { unsafe {} } }");
    package(root, "omgui-data-api", "", "use third_party::Value as External;\npub struct Data(External);\npub trait Read { fn read() -> vendor::Data; }\nimpl From<serde_json::Error> for Data { fn from(_: serde_json::Error) -> Self { Self } }");
    let (_, errors) = lint(root, false);
    assert!(errors.contains("omgui-util-api/src/lib.rs:1: unsafe blocks are forbidden"), "{errors}");
    for name in ["third_party::Value", "vendor::Data", "serde_json::Error"] {
        assert!(errors.contains(&format!("type path {name} is outside")), "{errors}");
    }
}
