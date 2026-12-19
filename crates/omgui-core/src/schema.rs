use crate::fail;
use omgui_core_api::{ElementKind, Value, attr, schema::{ElementSpec, EXTENSION_PREFIX, TEXT, native_attr}};
use omgui_util_api::error::{Errc, Result};

pub fn is_host_only_attr(name: &str) -> bool {
    matches!(name, attr::NATIVE_ID | attr::EDITOR_FILES | attr::PENDING_REWIND | attr::RUN_DETAILS | attr::APP_CONTEXT)
        || native_attr::contains(name) || name.starts_with("x-omgui-host-")
}

pub fn is_host_only_field(kind: ElementKind, name: &str) -> bool {
    is_host_only_attr(name) || (name == attr::ID && matches!(kind, ElementKind::Turn | ElementKind::Message))
}

pub fn is_shared_field(kind: ElementKind, name: &str, whole_session: bool) -> bool {
    match kind {
        ElementKind::Session => matches!(name, attr::ID | attr::SCHEMA | attr::HARNESS | attr::NODE | attr::CREATED)
            || (whole_session && name == attr::TITLE),
        _ => !is_host_only_field(kind, name),
    }
}

fn unknown(spec: &ElementSpec, name: &str) -> Result<()> {
    match spec.open || name.starts_with(EXTENSION_PREFIX) {
        true => Ok(()),
        false => fail(Errc::InvalidArgument, format!("<{}> has no attribute `{name}`", spec.kind)),
    }
}

fn required(kind: ElementKind, name: &str) -> Result<()> {
    fail(Errc::InvalidArgument, format!("<{kind}> requires attribute `{name}`"))
}

pub fn validate_insert<'a>(
    parent: Option<ElementKind>,
    kind: ElementKind,
    attrs: impl IntoIterator<Item = (&'a str, &'a Value)> + Clone,
) -> Result<()> {
    let spec = kind.spec();
    if !parent.map_or(spec.parents.is_empty(), |p| spec.parents.contains(&p)) {
        let under = parent.map_or("the document".to_owned(), |p| format!("<{p}>"));
        return fail(Errc::InvalidArgument, format!("<{kind}> can't sit under {under}"));
    }
    for (name, value) in attrs.clone() {
        validate_attr(spec, name, value)?;
    }
    match spec.attrs.iter().find(|a| a.required && !attrs.clone().into_iter().any(|(n, _)| n == a.name)) {
        Some(missing) => required(kind, missing.name),
        None => Ok(()),
    }
}

pub fn validate_set(kind: ElementKind, name: &str, value: Option<&Value>) -> Result<()> {
    let spec = kind.spec();
    match (name == TEXT, value) {
        (true, None | Some(Value::Str(_))) => Ok(()),
        (true, Some(_)) => fail(Errc::InvalidArgument, format!("`{TEXT}` takes a string")),
        (false, Some(value)) => validate_attr(spec, name, value),
        (false, None) => match spec.attr(name) {
            Some(a) if a.required => required(kind, a.name),
            Some(_) => Ok(()),
            None => unknown(spec, name),
        },
    }
}

fn validate_attr(spec: &ElementSpec, name: &str, value: &Value) -> Result<()> {
    let kind = spec.kind;
    let Some(attr) = spec.attr(name) else { return unknown(spec, name) };
    let got = value.value_type();
    if got != attr.ty {
        return fail(Errc::InvalidArgument, format!("<{kind} {name}> expects {:?}, got {got:?}", attr.ty));
    }
    match value {
        Value::Str(text) if !attr.values.is_empty() && !attr.values.contains(&text.as_str()) => {
            fail(Errc::InvalidArgument, format!("<{kind} {name}> doesn't allow `{text}`"))
        }
        _ => Ok(()),
    }
}
