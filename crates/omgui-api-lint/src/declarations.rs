use crate::{Package, Problems, names::Names};
use proc_macro2::Span;
use std::fs;
use std::path::{Path, PathBuf};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Expr, Item, Lit, Meta, TraitItem, UseTree, Visibility};

pub fn check(package: &Package, path: &Path, problems: &mut Problems) {
    Checker { package, problems, scopes: Vec::new(), sources: Vec::new(), generics: Vec::new() }
        .file(path, path.parent().unwrap());
}

struct Checker<'a> {
    package: &'a Package,
    problems: &'a mut Problems,
    scopes: Vec<Names>,
    generics: Vec<syn::Ident>,
    sources: Vec<PathBuf>,
}

impl Checker<'_> {
    fn file(&mut self, path: &Path, directory: &Path) {
        let source = match fs::read_to_string(path) {
            Ok(source) => source,
            Err(error) => return self.problems.report(path, 1, error.to_string()),
        };
        let file = match syn::parse_file(&source) {
            Ok(file) => file,
            Err(error) => return self.problems.report(path, error.span().start().line, error.to_string()),
        };
        self.sources.push(path.to_owned());
        self.module(&file.items, directory, path.parent().unwrap());
        self.sources.pop();
    }

    fn module(&mut self, items: &[Item], directory: &Path, attr_dir: &Path) {
        self.scopes.push(Names::new(self.package, items));
        for item in items {
            let Item::Mod(module) = item else {
                let count = self.generics.len();
                self.visit_item(item);
                self.generics.truncate(count);
                continue;
            };
            if let Some(token) = module.unsafety {
                self.reject(token.span, "unsafe is forbidden");
            }
            let name = module.ident.to_string();
            let child = directory.join(name.trim_start_matches("r#"));
            let custom = module.attrs.iter().find_map(|attr| {
                if attr.path().is_ident("path")
                    && let Meta::NameValue(value) = &attr.meta
                    && let Expr::Lit(expr) = &value.value
                    && let Lit::Str(path) = &expr.lit
                {
                    Some(attr_dir.join(path.value()))
                } else {
                    None
                }
            });
            if let Some((_, items)) = &module.content {
                let dir = custom.as_ref().unwrap_or(&child);
                self.module(items, dir, dir);
            } else if let Some(path) = custom {
                self.file(&path, path.parent().unwrap());
            } else if child.with_extension("rs").exists() {
                self.file(&child.with_extension("rs"), &child);
            } else {
                self.file(&child.join("mod.rs"), &child);
            }
        }
        self.scopes.pop();
    }

    fn reject(&mut self, span: Span, message: &str) {
        self.problems.report(self.sources.last().unwrap(), span.start().line, message);
    }

    fn check_path(&mut self, path: &syn::Path) {
        let root = &path.segments[0].ident;
        if self.generics.contains(root) {
            return;
        }
        let names = self.scopes.last().unwrap();
        let name = names.resolve(path);
        if !names.known(&name) {
            self.problems.report(self.sources.last().unwrap(), root.span().start().line,
                format!("type path {name} is outside this crate and its declared dependencies"));
        }
    }

    fn local(&self, tree: &UseTree, scope: usize) -> bool {
        match tree {
            UseTree::Group(group) => group.items.iter().all(|item| self.local(item, scope)),
            UseTree::Path(path) if path.ident == "crate" => self.local(&path.tree, 0),
            UseTree::Path(path) if path.ident == "self" => self.local(&path.tree, scope),
            UseTree::Path(path) if path.ident == "super" => scope > 0 && self.local(&path.tree, scope - 1),
            UseTree::Path(path) => self.scopes[scope].local.contains(&path.ident.to_string()),
            UseTree::Name(name) => self.scopes[scope].local.contains(&name.ident.to_string()),
            UseTree::Rename(rename) => self.scopes[scope].local.contains(&rename.ident.to_string()),
            UseTree::Glob(_) => true,
        }
    }
}

impl<'ast> Visit<'ast> for Checker<'_> {
    fn visit_item(&mut self, item: &'ast Item) {
        let message = match item {
            Item::Struct(_) | Item::Enum(_) | Item::Type(_) | Item::Const(_) => return visit::visit_item(self, item),
            Item::Trait(t) if t.unsafety.is_some() => "unsafe traits are forbidden",
            Item::Trait(_) => return visit::visit_item(self, item),
            Item::Use(i) if !matches!(i.vis, Visibility::Public(_)) => return,
            Item::Use(i) if i.leading_colon.is_none() && self.local(&i.tree, self.scopes.len() - 1) => return,
            Item::Use(_) => "pub use must re-export a declaration from this crate",
            Item::Impl(block) if block.unsafety.is_some() => "unsafe impls are forbidden",
            Item::Fn(_) | Item::Impl(_) => return visit::visit_item(self, item),
            Item::Static(_) => "static items are forbidden",
            Item::ForeignMod(_) | Item::ExternCrate(_) => "extern items are forbidden",
            Item::Macro(item) if item.mac.path.is_ident("include") => "include! is forbidden",
            Item::Macro(_) => return,
            _ => "only API declarations are allowed",
        };
        self.reject(item.span(), message);
    }

    fn visit_trait_item(&mut self, item: &'ast TraitItem) {
        match item {
            TraitItem::Fn(_) | TraitItem::Const(_) | TraitItem::Type(_) => visit::visit_trait_item(self, item),
            _ => self.reject(item.span(), "only trait declarations are allowed"),
        }
    }

    fn visit_generics(&mut self, generics: &'ast syn::Generics) {
        self.generics.extend(generics.type_params().map(|p| p.ident.clone()));
        visit::visit_generics(self, generics);
    }

    fn visit_type_path(&mut self, ty: &'ast syn::TypePath) {
        if ty.qself.is_none() || ty.qself.as_ref().is_some_and(|q| q.position > 0) {
            self.check_path(&ty.path);
        }
        visit::visit_type_path(self, ty);
    }

    fn visit_trait_bound(&mut self, bound: &'ast syn::TraitBound) {
        self.check_path(&bound.path);
        visit::visit_trait_bound(self, bound);
    }

    fn visit_signature(&mut self, sig: &'ast syn::Signature) {
        if let Some(token) = sig.unsafety {
            self.reject(token.span, "unsafe functions and methods are forbidden");
        }
        visit::visit_signature(self, sig);
    }

    fn visit_abi(&mut self, abi: &'ast syn::Abi) {
        self.reject(abi.span(), "extern ABI is forbidden");
    }

    fn visit_type_bare_fn(&mut self, ty: &'ast syn::TypeBareFn) {
        if let Some(token) = ty.unsafety {
            self.reject(token.span, "unsafe function types are forbidden");
        }
        visit::visit_type_bare_fn(self, ty);
    }

    fn visit_expr_unsafe(&mut self, expr: &'ast syn::ExprUnsafe) {
        self.reject(expr.span(), "unsafe blocks are forbidden");
    }
}
