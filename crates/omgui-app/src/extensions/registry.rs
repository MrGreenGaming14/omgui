use std::{collections::HashSet, path::Path, sync::Arc};
use omgui_ext_api::{Capability, CommandMatch, Manifest, Trust, ViewKind};
use omgui_tools_api::ToolSpec;
use tokio::sync::mpsc;
use crate::delegation::Request;
use super::{Extension, Installed};

/// Only the host grant store constructs approvals. A manifest cannot attest to
/// its own provenance, revision or user consent.
#[derive(Clone, Debug)]
pub struct Approval {
    pub id: String,
    pub version: String,
    pub revision: String,
    pub grants: Vec<Capability>,
}

pub(super) fn grants(manifest: &Manifest, origin: Trust, revision: &str, approval: Option<&Approval>) -> Result<Vec<Capability>, String> {
    if manifest.manifest != 1 || !omgui_ext_api::valid_id(&manifest.id) || manifest.version.is_empty() || manifest.trust != origin {
        return Err("invalid extension identity or manifest version".into());
    }
    if manifest.entry.runtime == omgui_ext_api::Runtime::Native && origin != Trust::Bundled {
        return Err("only bundled extensions may use native entry points".into());
    }
    let approved = approval.filter(|grant| grant.id == manifest.id && grant.version == manifest.version
        && !revision.is_empty() && grant.revision == revision);
    let mut grants = vec![Capability::Ui];
    for &cap in &manifest.permissions {
        if grants.contains(&cap) { continue; }
        if origin == Trust::Bundled || (origin == Trust::Imported && cap == Capability::StorageExtension)
            || approved.is_some_and(|approval| approval.grants.contains(&cap)) {
            grants.push(cap);
        } else if origin == Trust::Local {
            return Err(format!("approval required for {cap:?}"));
        }
    }
    Ok(grants)
}

fn validate(manifest: &Manifest, grants: &[Capability]) -> Result<(), String> {
    let contributes = &manifest.contributes;
    if !contributes.tools.is_empty() && !grants.contains(&Capability::ToolsRegister) {
        return Err("missing tools.register".into());
    }
    if !contributes.commands.is_empty() && !grants.contains(&Capability::CommandsRegister) {
        return Err("missing commands.register".into());
    }
    let owned = |id: &str| id == manifest.id || id.strip_prefix(&manifest.id)
        .and_then(|suffix| suffix.strip_prefix('.')).is_some_and(|name| !name.is_empty()
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')));
    let mut ids = HashSet::new();
    for id in contributes.tiles.iter().map(|tile| &tile.id).chain(contributes.slots.iter().map(|slot| &slot.id)) {
        if !owned(id) || !ids.insert(id) { return Err(format!("invalid contribution id: {id}")); }
    }
    for tile in &contributes.tiles {
        match tile.view.kind {
            ViewKind::Builtin if manifest.trust != Trust::Bundled => return Err("builtin views require bundled trust".into()),
            ViewKind::Frame if !matches!(manifest.trust, Trust::Bundled | Trust::Trusted) => return Err("frame views require trusted provenance".into()),
            _ => {}
        }
    }
    let mut roles = HashSet::new();
    for notice in &contributes.notices {
        if !owned(&notice.role) || !roles.insert(&notice.role)
            || matches!(notice.role.as_str(), "user" | "assistant" | "system" | "tool" | "reasoning" | "irc") {
            return Err("invalid notice role".into());
        }
    }
    Ok(())
}

#[derive(Default)]
pub(crate) struct Registry {
    pub(super) entries: Vec<Arc<Installed>>,
    pub(super) services: Option<Arc<dyn super::Services>>,
}

impl Registry {
    pub(crate) fn bundled(&mut self, data: &Path, manifest: Manifest, endpoint: super::Endpoint) -> Result<(), String> {
        let grants = grants(&manifest, Trust::Bundled, "", None)?;
        self.register(data, Extension { manifest, grants, endpoint }, &[]).map(drop)
    }

    pub(crate) fn new(data: &Path) -> Self {
        let mut registry = Self::default();
        crate::jam::register(&mut registry, data);
        registry
    }

    pub(crate) fn enabled(&self, id: &str) -> bool {
        self.entries.iter().any(|entry| entry.manifest.id == id && entry.enabled())
    }

    pub(crate) fn tool_enabled(&self, name: &str) -> bool {
        self.entries.iter().all(|entry| entry.enabled() || !entry.manifest.contributes.tools.iter().any(|tool| tool.name == name))
    }

    pub(super) fn lookup(&self, id: &str) -> Result<Arc<Installed>, String> {
        self.entries.iter().find(|entry| entry.manifest.id == id).cloned().ok_or_else(|| format!("unknown extension: {id}"))
    }

    pub(crate) fn register(&mut self, data: &Path, extension: Extension, reserved: &[ToolSpec]) -> Result<Arc<Installed>, String> {
        let manifest = &extension.manifest;
        validate(manifest, &extension.grants)?;
        if self.entries.iter().any(|entry| entry.manifest.id == manifest.id) {
            return Err(format!("duplicate extension: {}", manifest.id));
        }
        let mut tools: HashSet<_> = reserved.iter().map(|tool| tool.name.as_str()).collect();
        tools.insert("task_question");
        let mut actions = HashSet::new();
        let mut commands = HashSet::new();
        for other in self.entries.iter().map(|entry| &entry.manifest).chain([manifest]) {
            for gate in &other.contributes.gated_actions {
                if gate.action.is_empty() || !actions.insert(&gate.action)
                    || gate.tiles.iter().any(|id| !other.contributes.tiles.iter().any(|tile| tile.id == *id)) {
                    return Err(format!("invalid or duplicate gated action: {}", gate.action));
                }
            }
            for tool in &other.contributes.tools {
                if tool.name.is_empty() || !tool.name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                    || !tools.insert(&tool.name) { return Err(format!("invalid or duplicate tool: {}", tool.name)); }
            }
            for command in &other.contributes.commands {
                for name in std::iter::once(&command.name).chain(&command.aliases) {
                    if name.is_empty() || name.contains(char::is_whitespace) || name.starts_with('/') || !commands.insert(name.to_ascii_lowercase()) {
                        return Err(format!("invalid or duplicate command: {name}"));
                    }
                }
            }
        }
        let installed = Arc::new(Installed::new(data, extension)?);
        self.entries.push(installed.clone());
        Ok(installed)
    }

    pub(crate) fn tools(&self, send: &mpsc::Sender<Request>, tools: &mut Vec<ToolSpec>) {
        for entry in &self.entries {
            if entry.enabled() {
                tools.extend(entry.manifest.contributes.tools.iter().map(|tool| super::tool_spec(entry, tool, send)));
            }
        }
    }

    pub(super) fn command(&self, text: &str) -> Option<(Arc<Installed>, String, String)> {
        let text = text.trim_start();
        let slash = text.starts_with('/');
        let text = text.strip_prefix('/').unwrap_or(text);
        let end = text.find(char::is_whitespace).unwrap_or(text.len());
        let token = &text[..end];
        for entry in &self.entries {
            if !entry.enabled() { continue; }
            for command in &entry.manifest.contributes.commands {
                if !slash && command.r#match != CommandMatch::LeadingKeyword { continue; }
                if std::iter::once(&command.name).chain(&command.aliases).any(|name| token.eq_ignore_ascii_case(name)) {
                    return Some((entry.clone(), command.name.clone(), text[end..].trim_start().into()));
                }
            }
        }
        None
    }
}
