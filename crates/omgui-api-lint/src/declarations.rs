use crate::{Package, Problems, names::Names, purity};
use proc_macro2::Span;
use std::fs;
use std::path::{Path, PathBuf};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Expr, Item, Lit, Meta, TraitItem, UseTree, Visibility};

pub fn check(package: &Package, path: &Path, problems: &mut Problems) {
    Checker { package, problems, scopes: Vec::new(), sources: Vec::new(), generics: Vec::new(), method_body: false }
        .file(path, path.parent().unwrap());
}

struct Checker<'a> {
    package: &'a Package,
    method_body: bool,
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
            Item::Fn(_) => "free functions are forbidden",
            Item::Impl(block) => match purity::check(block, self.scopes.last().unwrap()) {
                Err(message) => message,
                Ok(()) => return visit::visit_item_impl(self, block),
            },
            Item::Static(_) => "static items are forbidden",
            Item::ForeignMod(_) | Item::ExternCrate(_) => "extern items are forbidden",
            Item::Macro(_) => "macro_rules! and macro invocations are forbidden",
            _ => "only API declarations are allowed",
        };
        self.reject(item.span(), message);
    }

    fn visit_trait_item(&mut self, item: &'ast TraitItem) {
        match item {
            TraitItem::Fn(method) if method.default.is_some() => self.reject(method.sig.span(), "trait methods cannot have default bodies"),
            TraitItem::Fn(method) if method.sig.unsafety.is_some() => self.reject(method.sig.span(), "unsafe methods are forbidden"),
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

    fn visit_impl_item_fn(&mut self, method: &'ast syn::ImplItemFn) {
        let count = self.generics.len();
        self.visit_signature(&method.sig);
        self.method_body = true;
        self.visit_block(&method.block);
        self.method_body = false;
        self.generics.truncate(count);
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

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.reject(mac.span(), "macro invocations are forbidden");
    }

    fn visit_expr(&mut self, expr: &'ast Expr) {
        match expr {
            Expr::Struct(e) => self.check_path(&e.path),
            Expr::Path(e) if e.path.segments.len() > 1 => self.check_path(&e.path),
            _ => (),
        }
        if self.method_body {
            if !matches!(expr, Expr::Macro(_)) {
                visit::visit_expr(self, expr);
            }
            return;
        }
        match expr {
            Expr::Lit(_) | Expr::Path(_) | Expr::Struct(_) | Expr::Array(_) | Expr::Tuple(_)
            | Expr::Repeat(_) | Expr::Reference(_) | Expr::Paren(_) => (),
            Expr::Unary(e) if matches!(e.op, syn::UnOp::Neg(_)) => (),
            Expr::Call(e) if matches!(*e.func, Expr::Path(_)) => (),
            Expr::Unsafe(_) => return self.reject(expr.span(), "unsafe blocks are forbidden"),
            _ => return self.reject(expr.span(), "expected a literal or const constructor"),
        }
        visit::visit_expr(self, expr);
    }
}
