mod declarations;
mod names;

use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

#[derive(Deserialize)]
struct Workspace {
    workspace_root: PathBuf,
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    manifest_path: PathBuf,
    dependencies: Vec<Dependency>,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    rename: Option<String>,
    kind: Option<String>,
    features: Vec<String>,
}

#[derive(Deserialize)]
struct Target {
    kind: Vec<String>,
    src_path: PathBuf,
}

const EDGE_ALLOWLIST: &str = "crates/omgui-api-lint/implementation-edges.txt";

fn api(name: &str) -> bool {
    name.starts_with("omgui-") && name.ends_with("-api")
}

fn forbidden_edge(from: &str, to: &str) -> bool {
    (from.starts_with("omgui-node-") && matches!(to, "omgui-app" | "omgui-harness"))
        || (from.starts_with("omgui-harness-")
            && !matches!(from, "omgui-harness-runtime" | "omgui-harness-api")
            && to == "omgui-harness")
}

impl Package {
    fn implementation(&self) -> bool {
        !api(&self.name)
            && !matches!(self.name.as_str(), "omgui-app-node" | "omgui-ci-features")
            && self.targets.iter().flat_map(|t| &t.kind).any(|kind| {
                matches!(kind.as_str(), "lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro")
            })
    }

    fn check(&self, packages: &[Package], problems: &mut Problems) {
        let manifest = &self.manifest_path;
        for dep in &self.dependencies {
            let allowed = match dep.kind.as_deref() {
                Some("dev") => self.name != "omgui-util-api" && (api(&dep.name) || !packages.iter().any(|pkg| pkg.name == dep.name)),
                None => match dep.name.as_str() {
                    "serde" => dep.features.iter().all(|feature| feature == "derive"),
                    "serde_json" => matches!(self.name.as_str(), "omgui-util-api" | "omgui-tools-api"),
                    "bytes" => self.name == "omgui-tools-api",
                    name => self.name != "omgui-util-api" && api(name) && packages.iter().any(|pkg| pkg.name == name),
                },
                _ => false,
            };
            if !allowed {
                let kind = dep.kind.as_deref().unwrap_or("normal");
                problems.report(manifest, 1, format!("{}: forbidden {kind} dependency {}", self.name, dep.name));
            }
        }
        let build = manifest.with_file_name("build.rs");
        if build.exists() {
            problems.report(&build, 1, "build.rs is forbidden");
        }
        for target in &self.targets {
            let path = &target.src_path;
            if target.kind.iter().any(|kind| kind == "custom-build") {
                if *path != build {
                    problems.report(path, 1, "custom build scripts are forbidden");
                }
                continue;
            }
            if target.kind.iter().any(|kind| kind == "proc-macro") {
                problems.report(manifest, 1, "proc-macro crates are forbidden");
            }
            declarations::check(self, path, problems);
        }
    }
}

struct Problems {
    root: PathBuf,
    messages: BTreeSet<(PathBuf, usize, String)>,
}

impl Problems {
    fn report(&mut self, path: &Path, line: usize, message: impl Into<String>) {
        let path = path.strip_prefix(&self.root).unwrap_or(path);
        self.messages.insert((path.to_owned(), line, message.into()));
    }
}

fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let output = Command::new("cargo")
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .output()?;
    if !output.status.success() {
        eprint!("{}", String::from_utf8_lossy(&output.stderr));
        return Ok(ExitCode::FAILURE);
    }
    let workspace: Workspace = serde_json::from_slice(&output.stdout)?;
    let mut problems = Problems { root: workspace.workspace_root, messages: BTreeSet::new() };
    let implementations: BTreeSet<_> = workspace.packages.iter()
        .filter(|pkg| pkg.implementation()).map(|pkg| pkg.name.as_str()).collect();
    let mut edges = BTreeSet::new();
    let mut manifests = std::collections::BTreeMap::new();
    for pkg in &workspace.packages {
        if api(&pkg.name) {
            pkg.check(&workspace.packages, &mut problems);
        } else if implementations.contains(pkg.name.as_str()) {
            for dep in &pkg.dependencies {
                if dep.kind.is_none() && pkg.name != dep.name && implementations.contains(dep.name.as_str()) {
                    let edge = format!("{} -> {}", pkg.name, dep.name);
                    if forbidden_edge(&pkg.name, &dep.name) {
                        problems.report(&pkg.manifest_path, 1, format!("forbidden boundary edge: {edge}"));
                    }
                    manifests.entry(edge.clone()).or_insert_with(|| pkg.manifest_path.clone());
                    edges.insert(edge);
                }
            }
        }
    }
    let path = problems.root.join(EDGE_ALLOWLIST);
    let mut allowed = BTreeSet::new();
    let mut previous: Option<&str> = None;
    let raw = std::fs::read_to_string(&path)?;
    for (index, line) in raw.lines().enumerate() {
        let entry = line.trim();
        if entry.is_empty() {
            continue;
        }
        let Some((from, to)) = entry.split_once(" -> ") else {
            problems.report(&path, index + 1, format!("invalid implementation edge entry: {entry}"));
            continue;
        };
        if forbidden_edge(from, to) {
            problems.report(&path, index + 1, format!("forbidden boundary edge: {entry}"));
        }
        if previous.is_some_and(|prev| entry <= prev) {
            problems.report(&path, index + 1, format!("implementation edges must be strictly sorted and unique: {entry}"));
        }
        previous = Some(entry);
        allowed.insert(entry.to_owned());
    }
    println!("Implementation edges: {} (allowed: {})", edges.len(), allowed.len());
    for edge in edges.difference(&allowed) {
        let manifest = manifests.get(edge).map(PathBuf::as_path).unwrap_or(&path);
        problems.report(manifest, 1, format!("unexpected implementation edge: {edge}"));
    }
    for edge in allowed.difference(&edges) {
        problems.report(&path, 1, format!("stale implementation edge: remove {edge}"));
    }
    for edge in &edges {
        println!("{edge}");
    }
    if problems.messages.is_empty() {
        return Ok(ExitCode::SUCCESS);
    }
    for (path, line, message) in problems.messages {
        eprintln!("{}:{line}: {message}", path.display());
    }
    Ok(ExitCode::FAILURE)
}
