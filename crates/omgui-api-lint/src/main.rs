mod declarations;
mod layers;
mod names;

use layers::{classified, forbidden_edge};

use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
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

const DEV_ALLOWLIST: &str = "crates/omgui-api-lint/dev-edges.txt";

impl Package {
    fn check(&self, packages: &[Package], problems: &mut Problems) {
        let manifest = &self.manifest_path;
        for dep in &self.dependencies {
            let allowed = match dep.kind.as_deref() {
                Some("dev") => self.name != "omgui-util-api" && (api(&dep.name) || !packages.iter().any(|pkg| pkg.name == dep.name)),
                None => match dep.name.as_str() {
                    "serde" => dep.features.iter().all(|feature| feature == "derive"),
                    // ext-api carries JSON-RPC frames, settings and contribution schemas.
                    "serde_json" => matches!(self.name.as_str(), "omgui-util-api" | "omgui-tools-api" | "omgui-ext-api"),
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

fn check_dev_edges(edges: BTreeMap<String, &Path>, problems: &mut Problems) -> std::io::Result<()> {
    let path = problems.root.join(DEV_ALLOWLIST);
    let mut exceptions = BTreeSet::new();
    let raw = std::fs::read_to_string(&path)?;
    for (index, line) in raw.lines().enumerate() {
        let Some((edge, reason)) = line.split_once(" # ") else {
            problems.report(&path, index + 1, "dev-edge requires a reason after ` # `");
            continue;
        };
        if reason.trim().is_empty() || exceptions.last().is_some_and(|prev: &&str| edge <= *prev) {
            problems.report(&path, index + 1, "dev-edges must be sorted, unique and justified");
        }
        if !edges.contains_key(edge) {
            problems.report(&path, index + 1, format!("stale dev-edge: remove {edge}"));
        }
        exceptions.insert(edge);
    }
    for (edge, manifest) in edges {
        if !exceptions.contains(edge.as_str()) {
            problems.report(manifest, 1, format!("forbidden dev-edge: {edge}"));
        }
    }
    Ok(())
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
    let members: BTreeSet<_> = workspace.packages.iter().map(|pkg| pkg.name.as_str()).collect();
    let mut edges = BTreeMap::new();
    let mut dev_edges = BTreeMap::new();
    layers::check_primitives(&workspace.packages, &mut problems);
    for pkg in &workspace.packages {
        let from = pkg.name.as_str();
        let manifest = pkg.manifest_path.strip_prefix(&problems.root)?;
        if !classified(from, manifest) {
            problems.report(&pkg.manifest_path, 1, format!("unclassified workspace package: {from}"));
        }
        if api(from) {
            pkg.check(&workspace.packages, &mut problems);
        }
        for dep in &pkg.dependencies {
            let to = dep.name.as_str();
            if from == to || !members.contains(to) || api(to) { continue; }
            let forbidden = forbidden_edge(from, to);
            if dep.kind.as_deref() == Some("dev") {
                if forbidden && layers::private_edge(from, to) {
                    problems.report(&pkg.manifest_path, 1, format!("forbidden private dev-edge: {from} -> {to}"));
                } else if forbidden || layers::root(to) {
                    dev_edges.insert(format!("{from} -> {to}"), pkg.manifest_path.as_path());
                }
                continue;
            }
            if forbidden {
                problems.report(&pkg.manifest_path, 1, format!("forbidden boundary edge: {from} -> {to}"));
            }
            if !api(from) {
                edges.insert(format!("{from} -> {to}"), pkg.manifest_path.as_path());
            }
        }
    }
    check_dev_edges(dev_edges, &mut problems)?;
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
        allowed.insert(entry);
    }
    println!("Implementation edges: {} (allowed: {})", edges.len(), allowed.len());
    for &entry in &allowed {
        if !edges.contains_key(entry) {
            problems.report(&path, 1, format!("stale implementation edge: remove {entry}"));
        }
    }
    for (edge, manifest) in edges {
        if !allowed.contains(edge.as_str()) {
            problems.report(manifest, 1, format!("unexpected implementation edge: {edge}"));
        }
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
