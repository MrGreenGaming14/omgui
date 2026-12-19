use syn::punctuated::Punctuated;
use syn::{Expr, FnArg, ImplItem, ImplItemFn, ItemImpl, Pat, Stmt, Token};
use crate::names::Names;

pub fn check(block: &ItemImpl, names: &Names) -> Result<(), &'static str> {
    let Some((None, path, _)) = &block.trait_ else {
        return Err("manual impl must implement a standard vocabulary trait");
    };
    if block.unsafety.is_some() || block.defaultness.is_some() {
        return Err("unsafe and default impls are forbidden");
    }
    let full = names.resolve(path);
    let standard = full.strip_prefix("std::").or_else(|| full.strip_prefix("core::"));
    let methods: &[&str] = match standard {
        Some("convert::From") => &["from"],
        Some("convert::TryFrom") => &["try_from"],
        Some("fmt::Display") => &["fmt"],
        Some("error::Error") => &["source", "description", "cause", "provide"],
        Some("default::Default") => &["default"],
        Some("str::FromStr") => &["from_str"],
        Some("cmp::PartialEq") => &["eq", "ne"],
        Some("cmp::Eq") => &[],
        Some("cmp::PartialOrd") => &["partial_cmp", "lt", "le", "gt", "ge"],
        Some("cmp::Ord") => &["cmp", "min", "max", "clamp"],
        Some("hash::Hash") => &["hash", "hash_slice"],
        _ => return Err("manual impl must implement a standard vocabulary trait"),
    };
    for item in &block.items {
        match item {
            ImplItem::Type(_) => (),
            ImplItem::Fn(method) if methods.contains(&method.sig.ident.to_string().as_str()) => {
                if !pure(method) {
                    return Err("manual impl method must be one pure expression");
                }
            }
            _ => return Err("manual impl may only declare vocabulary trait members"),
        }
    }
    Ok(())
}

fn pure(method: &ImplItemFn) -> bool {
    if method.sig.unsafety.is_some() || method.sig.abi.is_some() {
        return false;
    }
    let [Stmt::Expr(expr, None)] = method.block.stmts.as_slice() else { return false };
    let params = method.sig.inputs.iter().filter_map(|arg| match arg {
        FnArg::Receiver(_) => Some("self".to_owned()),
        FnArg::Typed(arg) => match &*arg.pat {
            Pat::Ident(pat) => Some(pat.ident.to_string()),
            _ => None,
        },
    }).collect();
    Body { params, wrote: false }.expression(expr, true)
}

fn pattern(pat: &Pat) -> bool {
    match pat {
        Pat::Wild(_) | Pat::Path(_) | Pat::Lit(_) => true,
        Pat::Or(p) => p.cases.iter().all(pattern),
        _ => false,
    }
}

struct Body {
    params: Vec<String>,
    wrote: bool,
}

impl Body {
    fn parameter(&self, expr: &Expr) -> bool {
        matches!(expr, Expr::Path(p) if self.params.iter().any(|s| p.path.is_ident(s.as_str())))
    }

    fn expression(&mut self, expr: &Expr, allow_match: bool) -> bool {
        match expr {
            Expr::Lit(_) | Expr::Path(_) => true,
            Expr::Tuple(e) => e.elems.is_empty(),
            Expr::Paren(e) => self.expression(&e.expr, allow_match),
            Expr::Struct(e) => e.fields.iter().all(|f| self.expression(&f.expr, allow_match))
                && e.rest.as_ref().is_none_or(|base| self.expression(base, allow_match)),
            Expr::Field(e) => self.expression(&e.base, allow_match),
            Expr::MethodCall(e) if self.parameter(&e.receiver) && e.turbofish.is_none() => {
                if e.method == "write_str" && !self.wrote && e.args.len() == 1 {
                    self.wrote = true;
                    let arg = &e.args[0];
                    return match arg {
                        Expr::Reference(r) => self.expression(&r.expr, false),
                        _ => self.expression(arg, false),
                    };
                }
                e.args.is_empty()
            }
            Expr::Macro(e) if e.mac.path.is_ident("write") && !self.wrote => {
                self.wrote = true;
                let Ok(args) = e.mac.parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated) else { return false };
                args.first().is_some_and(|f| self.parameter(f))
                    && args.iter().skip(1).all(|arg| self.expression(arg, false))
            }
            Expr::Call(e) if e.args.len() == 1 => {
                matches!(&*e.func, Expr::Path(path) if ["Ok", "Err", "Some"].iter().any(|name| path.path.is_ident(name)))
                    && self.expression(&e.args[0], allow_match)
            }
            Expr::Match(e) if allow_match => self.expression(&e.expr, false)
                && e.arms.iter().all(|arm| arm.guard.is_none() && pattern(&arm.pat) && self.expression(&arm.body, false)),
            _ => false,
        }
    }
}
