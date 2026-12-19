use crate::Package;
use std::collections::{HashMap, HashSet};
use syn::{Item, Path, UseTree};

#[derive(Default)]
pub struct Names {
    pub local: HashSet<String>,
    imports: HashMap<String, String>,
    roots: HashSet<String>,
}

impl Names {
    pub fn new(package: &Package, items: &[Item]) -> Self {
        let mut names = Self::default();
        for dep in &package.dependencies {
            if dep.kind.is_none() {
                names.roots.insert(dep.rename.as_ref().unwrap_or(&dep.name).replace('-', "_"));
            }
        }
        for item in items {
            let ident = match item {
                Item::Struct(i) => &i.ident,
                Item::Enum(i) => &i.ident,
                Item::Mod(i) => &i.ident,
                Item::Trait(i) => &i.ident,
                Item::Type(i) => &i.ident,
                Item::Const(i) => &i.ident,
                Item::Fn(i) => &i.sig.ident,
                Item::Use(i) => {
                    names.collect("", &i.tree);
                    continue;
                }
                _ => continue,
            };
            names.local.insert(ident.to_string());
        }
        names
    }

    fn collect(&mut self, prefix: &str, tree: &UseTree) {
        let (name, alias) = match tree {
            UseTree::Group(group) => {
                for tree in &group.items {
                    self.collect(prefix, tree);
                }
                return;
            }
            UseTree::Path(path) => return self.collect(&format!("{prefix}{}::", path.ident), &path.tree),
            UseTree::Name(name) => (&name.ident, &name.ident),
            UseTree::Rename(rename) => (&rename.ident, &rename.rename),
            UseTree::Glob(_) => return,
        };
        let path = if name == "self" { prefix.trim_end_matches("::").to_owned() } else { format!("{prefix}{name}") };
        let local = if alias == "self" { path.rsplit("::").next().unwrap().to_owned() } else { alias.to_string() };
        self.imports.insert(local, path);
    }

    pub fn resolve(&self, path: &Path) -> String {
        let mut segments = path.segments.iter();
        let first = segments.next().unwrap().ident.to_string();
        let mut name = if path.leading_colon.is_some() {
            first
        } else if self.local.contains(&first) {
            format!("self::{first}")
        } else if let Some(full) = self.imports.get(&first) {
            match full.split_once("::") {
                Some((root, _)) if self.local.contains(root) => format!("self::{full}"),
                _ => full.clone(),
            }
        } else {
            first
        };
        for segment in segments {
            name.push_str("::");
            name.push_str(&segment.ident.to_string());
        }
        name
    }

    pub fn known(&self, name: &str) -> bool {
        let Some((root, _)) = name.split_once("::") else { return true };
        self.roots.contains(root) || matches!(root, "crate" | "self" | "super" | "Self" | "std" | "core" | "alloc")
    }
}
