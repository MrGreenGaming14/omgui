use super::*;
use omgui_core_api::{DecisionKind, DecisionStatus, Dom, Draft, ElementKind, Node, NodeId, PatchSink, attr, writer::DomWriter};
use omgui_model_config::{agents::{self, AgentDefinition, AgentSource, ModelSpec}, config::OmpConfig};
use omgui_settings_api::{OmpFiles, selector::BUILTIN_ROLES};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

fn root_info(app: &Runtime, session: &str) -> (Option<String>, Option<std::path::PathBuf>, Option<String>, Option<String>) {
    delegation::session_tools::with_local_dom(app, session, |dom| {
        let root = dom.root()?;
        Some((root.str_attr(attr::PROJECT).filter(|s| !s.is_empty()).map(str::to_owned),
            root.str_attr(attr::CWD).filter(|s| !s.is_empty()).map(Into::into),
            root.str_attr(attr::PARENT_SESSION).map(str::to_owned), root.str_attr(attr::TITLE).map(str::to_owned)))
    }).flatten().unwrap_or_default()
}

pub(super) fn read(app: &Runtime, owner: &str, session: &str) -> RpcResult {
    let (project, cwd, parent, title) = root_info(app, session);
    let config = app.services.config.load().map_err(|e| e.to_string())?;
    let overrides = if let Some(project) = project {
        let settings = omgui_projects::FileSettingsStore::in_data_dir(app.handle.data_dir()).load(&project).map_err(|e| e.to_string())?;
        serde_json::to_value(settings).map_err(|e| e.to_string())?.get_mut(owner).map(Value::take).unwrap_or(json!({}))
    } else { json!({}) };
    let role = parent.as_ref().and_then(|parent| delegation::session_tools::with_local_dom(app, parent, |dom| {
        delegation::task_job(dom, session)?.str_attr(attr::AGENT).map(str::to_owned)
    }).flatten());
    let runner = parent.is_some_and(|parent| delegation::runner_child(app, &parent, session));
    let policy = config.interop;
    Ok(json!({"cwd":cwd,"overrides":overrides,"role":role.or(title),"runner":runner,
        "enabled":policy.inject("omp") && policy.target("omp"),"limit":policy.max_live}))
}

fn agent(definition: &AgentDefinition) -> Value {
    let model = match definition.model() {
        Some(ModelSpec::One(model)) => Some(model),
        Some(ModelSpec::Chain(models)) => models.into_iter().next(),
        None => None,
    };
    json!({"body":definition.body(),"model":model,"effort":definition.thinking_level().filter(|s| *s != "inherit")})
}

pub(super) fn agents(app: &Runtime, session: &str, source: Option<String>) -> RpcResult {
    if let Some(source) = source { return agents::parse(&source).map(|d| agent(&d)).map_err(|e| e.to_string()); }
    let cwd = root_info(app, session).1;
    let dir = std::env::var_os("PI_CODING_AGENT_DIR").filter(|s| !s.is_empty()).map(std::path::PathBuf::from)
        .unwrap_or_else(|| omgui_exec::paths::home().unwrap_or_default().join(".omp/agent"));
    let mut definitions = BTreeMap::new();
    for file in agents::list(&dir, cwd.as_deref()).0.into_iter().filter(|f| f.enabled) {
        let Some(name) = file.path.file_stem().and_then(|name| name.to_str()) else { continue };
        if file.source == AgentSource::Project || !definitions.contains_key(name) { definitions.insert(name.to_owned(), agent(&file.definition)); }
    }
    let mut roles: BTreeSet<_> = BUILTIN_ROLES.map(str::to_owned).into();
    let mut complete = true;
    let project = cwd.map(|path| OmpFiles::new(path.join(".omp")).config());
    for path in [OmpFiles::new(dir).config()].into_iter().chain(project) {
        match OmpConfig::load(&path).and_then(|config| config.model_roles()) {
            Ok(assignments) => roles.extend(assignments.into_iter().map(|assignment| assignment.role)),
            Err(_) => complete = false,
        }
    }
    Ok(json!({"defaults":definitions,"roles":roles,"complete":complete}))
}

pub(super) fn card(app: &Runtime, owner: &str, session: &str, request: &str, card: Value) -> RpcResult {
    if card_owner(request) != Some(owner) { return Err("unowned card".into()); }
    let Some(writer) = app.sessions().writer(session) else { return Ok(Value::Null) };
    let (existing, root) = writer.with_dom(|dom| {
        let existing = dom.iter().find(|node| node.is_waiting_decision() && node.str_attr(attr::REQUEST_ID) == Some(request)).map(|n| n.id);
        (existing, dom.root().map(|n| n.id))
    });
    if let Some(id) = existing {
        let dom = DomWriter::new(writer.as_ref());
        if card.is_null() { dom.close(id, DecisionStatus::Cancelled).map_err(|e| e.to_string())?; }
        else if let Some(values) = card.get("values") {
            if card["decision"].as_u64() != Some(id.0) { return Err("stale decision".into()); }
            dom.answer(id, serde_json::from_value::<Vec<String>>(values.clone()).map_err(|e| e.to_string())?,
                card["by"].as_str().unwrap_or("user"), card["reason"].as_str()).map_err(|e| e.to_string())?;
        }
        return Ok(json!(id.0));
    }
    if card.is_null() { return Ok(Value::Null); }
    let options: Vec<String> = serde_json::from_value(card["options"].clone()).map_err(|e| e.to_string())?;
    let attrs = [
        (attr::KIND, omgui_core_api::Value::from(DecisionKind::Question)),
        (attr::STATUS, DecisionStatus::Waiting.into()), (attr::REQUEST_ID, request.to_owned().into()),
        (attr::TITLE, card["title"].as_str().ok_or("missing title")?.to_owned().into()),
        (attr::OPTIONS, options.into()), (attr::CREATED, omgui_util_api::time::now_ms().into()),
    ];
    let patch = writer.commit(Draft::insert(root.ok_or("missing root")?, ElementKind::Decision, attrs,
        card["body"].as_str().ok_or("missing body")?.to_owned())).map_err(|e| e.to_string())?;
    Ok(json!(patch.node.0))
}

fn app_approval(dom: &Dom, decision: &Node, entry: &Installed) -> bool {
    if !decision.is_waiting_approval() { return false; }
    let parent = dom.get(decision.parent);
    let named = decision.int_attr(attr::CALL).and_then(|id| dom.get(NodeId(u64::try_from(id).ok()?)))
        .filter(|call| call.kind == ElementKind::Call && call.parent == decision.parent);
    let Some(tool) = named.or(parent).filter(|call| call.kind == ElementKind::Call)
        .and_then(|call| call.str_attr(attr::TOOL)) else { return false };
    let tool = delegation::interop_tool(tool);
    if tool == Some("subagent") {
        return dom.root().and_then(|root| root.str_attr(attr::HARNESS))
            .is_some_and(omgui_tools::supports_session_subagent);
    }
    tool.is_some_and(|name| entry.manifest.contributes.tools.iter().any(|spec| spec.name == name)) || matches!(tool, Some(
        "delegate" | "task_cancel" | "task_answer" | "task_question" | "session_send" | "session_interrupt"))
}

pub(super) fn allow(app: &Runtime, entry: &Installed, session: &str, decision: u64) -> RpcResult {
    let Some(open) = app.sessions().get(session) else { return Ok(Value::Null); };
    let Some(binding) = open.live_harness() else { return Ok(Value::Null); };
    let decisions = open.with_journal(|dom| dom.iter().filter(|node| (decision == 0 || decision == node.id.0)
        && app_approval(dom, node, entry)).map(|node| node.id).collect::<Vec<_>>());
    for decision in decisions {
        let answer = app.handle.answer_bound(session, &binding, decision, omgui_harness_api::Answer {
            values: vec![omgui_core_api::answer::ALLOW_ONCE.into()], by: entry.manifest.id.clone(), ..Default::default()
        });
        app.launch(Effects::job(move |app| async move {
            if let Err(error) = answer.await { app.orchestration_notice(error.to_string()); }
        }));
    }
    Ok(Value::Null)
}
