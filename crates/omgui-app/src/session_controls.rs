//! Model, reasoning, chat mode and permission selections for local session journals.

use std::{collections::BTreeMap, path::PathBuf};

use omgui_contracts_base::{delegation::AccessLevel, session::role_note};
use omgui_contracts_harness::{Feature, HarnessModel, HarnessSession, ModelSelection, ModelSwitch, SessionConfig, SessionState};
use omgui_core::{Dom, Draft, Node, PatchSink, SessionMode, Value, attr};
use omgui_harness::{omp::{HARNESS as OMP, account::{OmpLaunch, OmpService}}, registry};
use omgui_settings::{app::ApprovalPreference, models::{config::{OmpConfig, RoleAssignment}, files::{OmpFiles, OmpFilesResolver as _}, rpc::OmpRpc as _}};
use omgui_util::{LockExt as _, error::{Errc, Error, Result, fail}};
use serde::{Deserialize, Serialize};

use crate::{Application, RegisteredAdapter, policy::project_access};

const APPROVAL: &str = "x-omgui-host-session-approval";
const NEXT_MODEL: &str = "x-omgui-host-next-model";
const ROLE_NOTE: &str = "x-omgui-host-next-role-note";

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase", deny_unknown_fields)]
pub enum Selection {
    Model(String),
    Role(String),
    Effort(String),
    Mode(String),
    Permission(String),
    ResetModel,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LaunchChoices {
    pub model: Option<String>,
    pub role: Option<String>,
    pub effort: Option<String>,
    pub mode: Option<String>,
    pub permission: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Controls {
    harness: String,
    model: Option<String>,
    role: Option<String>,
    permission: Option<String>,
    effort: Option<String>,
    effort_supported: bool,
    mode: &'static str,
    plan_requires_ask: bool,
    plan_unavailable: Option<&'static str>,
    delegated_access: Option<&'static str>,
    models: Vec<ModelChoice>,
    role_models: BTreeMap<String, RoleModel>,
    roles: Vec<String>,
    permissions: &'static [&'static str],
    bound: bool,
    model_pending: bool,
    permission_on_resume: bool,
    model_unavailable: Option<String>,
    roles_unavailable: Option<String>,
}

#[derive(Clone, Serialize)]
pub(super) struct ModelChoice { id: String, name: String, efforts: Vec<String> }

#[derive(Serialize)]
struct RoleModel { model: String, effort: Option<String> }

struct ModelPick { model: String, role: Option<String>, effort: Option<String> }

impl ModelPick {
    fn read(root: &Node) -> Option<Self> {
        let [model, role, effort] = root.attr(NEXT_MODEL)?.as_list()? else { return None; };
        let optional = |value: &Value| value.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        Some(Self { model: model.as_str()?.to_owned(), role: optional(role), effort: optional(effort) })
    }

    fn record(&self) -> Value {
        Value::List(vec![self.model.as_str().into(), self.role.as_deref().unwrap_or_default().into(), self.effort.as_deref().unwrap_or_default().into()])
    }

    fn apply(self, config: &mut SessionConfig) {
        config.model = Some(self.model);
        config.model_role = self.role;
        config.effort = self.effort;
    }
}

fn check_choice(name: &str, value: &str, limit: usize) -> Result<()> {
    if value.is_empty() || value.len() > limit || value.trim() != value || value.chars().any(char::is_control) {
        return fail(Errc::InvalidArgument, format!("Invalid {name} selection"));
    }
    Ok(())
}

fn check_model(reg: &RegisteredAdapter, model: &str) -> Result<()> {
    check_choice("model", model, 512)?;
    if reg.adapter.capabilities().model_switch == ModelSwitch::Never {
        return fail(Errc::Unsupported, "This harness does not offer model switching");
    }
    if reg.adapter.harness() == OMP && omgui_settings::models::selector::ModelRef::split(model).is_none() {
        return fail(Errc::InvalidArgument, "Choose a provider/model from the OMP catalog");
    }
    Ok(())
}

fn check_effort(reg: &RegisteredAdapter, effort: &str) -> Result<()> {
    check_choice("effort", effort, 64)?;
    if !reg.adapter.capabilities().effort {
        return fail(Errc::Unsupported, "This harness does not offer effort selection");
    }
    Ok(())
}

fn check_model_effort(models: &[ModelChoice], model: Option<&str>, effort: &str) -> Result<()> {
    let model = model.ok_or_else(|| Error::new(Errc::NotFound, "Choose a model before selecting effort"))?;
    if !models.iter().any(|row| row.id == model && row.efforts.iter().any(|level| level == effort)) {
        return fail(Errc::Unsupported, format!("{model} does not report support for {effort} effort"));
    }
    Ok(())
}

fn parse_mode(mode: &str) -> Result<SessionMode> {
    SessionMode::parse(mode).ok_or_else(|| Error::new(Errc::InvalidArgument, "Unknown chat mode"))
}

fn check_role(reg: &RegisteredAdapter, role: &str) -> Result<()> {
    check_choice("role", role, 128)?;
    if !registry::find(reg.adapter.harness()).is_some_and(|entry| entry.traits.has_roles) {
        return fail(Errc::Unsupported, "This harness does not offer model roles");
    }
    Ok(())
}

fn check_permission(reg: &RegisteredAdapter, mode: &str) -> Result<()> {
    if !reg.approval_modes.contains(&mode) {
        return fail(Errc::Unsupported, "This permission mode is not supported by the session's harness");
    }
    Ok(())
}

fn new_preference(mode: String) -> ApprovalPreference {
    ApprovalPreference { mode, selection: omgui_util::text::unique("session-access") }
}

pub(super) fn journal_approval(dom: &Dom) -> Option<ApprovalPreference> {
    let [mode, selection] = dom.root()?.attr(APPROVAL)?.as_list()? else { return None; };
    Some(ApprovalPreference { mode: mode.as_str()?.to_owned(), selection: selection.as_str()?.to_owned() })
}

fn approval_record(pref: &ApprovalPreference) -> Value {
    Value::List(vec![pref.mode.as_str().into(), pref.selection.as_str().into()])
}

fn root(dom: &Dom) -> Result<&Node> {
    dom.root().ok_or_else(|| Error::new(Errc::NotFound, "This session has no journal root"))
}

fn permission_is_locked(root: &Node) -> bool { root.attr(attr::DELEGATED_ACCESS).is_some() }

fn permission_ceiling(root: &Node) -> Option<&'static str> {
    permission_is_locked(root).then(|| root.str_attr(attr::DELEGATED_ACCESS).and_then(|mode| AccessLevel::parse(mode).ok()).unwrap_or(AccessLevel::ReadOnly).as_str())
}

// Drafts may read a registered project's model role assignments, but the
// catalog must not start omp in that project before the user starts a session.
fn omp_probe(launch: &OmpLaunch) -> OmpService {
    OmpService::new(OmpLaunch { cwd: None, ..launch.clone() })
}

async fn omp_roles(launch: &OmpLaunch, locate: bool, resolved: Option<OmpFiles>) -> Result<(Vec<RoleAssignment>, bool)> {
    let files = if let Some(files) = resolved {
        files
    } else if locate {
        OmpLaunch { cwd: None, ..launch.clone() }.resolve().await?
    } else {
        let path = std::env::var_os("PI_CODING_AGENT_DIR").filter(|dir| !dir.is_empty()).map(PathBuf::from)
            .or_else(|| omgui_util::fs::home().map(|home| home.join(".omp/agent")))
            .ok_or_else(|| Error::new(Errc::NotFound, "Can't locate OMP's agent folder"))?;
        OmpFiles::new(path)
    };
    let project = launch.cwd.as_ref().map(|cwd| cwd.join(".omp/config.yml"));
    tokio::task::spawn_blocking(move || {
        let mut roles = OmpConfig::load(&files.config())?.model_roles()?;
        let mut project_default = false;
        if let Some(project) = project {
            for role in OmpConfig::load(&project)?.model_roles()? {
                project_default |= role.role == "default";
                if let Some(global) = roles.iter_mut().find(|each| each.role == role.role) { *global = role; }
                else { roles.push(role); }
            }
        }
        Ok((roles, project_default))
    }).await?
}

async fn draft_catalog(omp: &OmpService) -> Result<Vec<ModelChoice>> {
    let (models, levels) = tokio::join!(omp.get_available_models(), omp.model_efforts());
    let mut levels = levels.unwrap_or_default();
    Ok(models?.into_iter().map(|model| {
        let id = model.selector();
        let efforts = levels.remove(&id).unwrap_or_else(|| {
            model.extra.get("thinking").and_then(|value| value.get("efforts"))
                .and_then(serde_json::Value::as_array).into_iter().flatten()
                .filter(|_| model.reasoning).filter_map(serde_json::Value::as_str).map(str::to_owned).collect()
        });
        let name = if model.name.is_empty() { model.id } else { model.name };
        ModelChoice { id, name, efforts }
    }).collect())
}

async fn live_catalog(running: &dyn HarnessSession) -> Result<Vec<ModelChoice>> {
    running.models().await.map(|models| models.into_iter()
        .map(|HarnessModel { id, name, efforts, .. }| ModelChoice { id, name, efforts }).collect())
}

fn catalog_result(result: Result<Vec<ModelChoice>>) -> (Vec<ModelChoice>, Option<String>) {
    match result {
        Ok(mut models) => {
            models.sort_by(|left, right| left.id.cmp(&right.id));
            models.dedup_by(|left, right| left.id == right.id);
            (models, None)
        }
        Err(error) => (Vec::new(), Some(error.to_string())),
    }
}

fn idle(running: &dyn HarnessSession) -> Result<()> {
    if running.state() != SessionState::Idle || running.has_pending_input() {
        return fail(Errc::Busy, "Wait until the current turn ends");
    }
    Ok(())
}

fn omp_launch(cwd: Option<PathBuf>, executable: Option<PathBuf>) -> OmpLaunch {
    let mut launch = OmpLaunch { cwd, ..OmpLaunch::default() };
    if let Some(executable) = executable { launch.executable = executable.into(); }
    launch
}

impl Application {
    pub async fn configure_session_launch(&self, harness: &str, config: &mut SessionConfig, choices: LaunchChoices) -> Result<()> {
        let reg = self.require_adapter(harness)?;
        if choices.model.is_some() && choices.role.is_some() {
            return fail(Errc::InvalidArgument, "Choose either a model or a role");
        }
        if let Some(model) = choices.model { check_model(&reg, &model)?; config.model = Some(model); }
        if let Some(role) = choices.role { check_role(&reg, &role)?; config.model_role = Some(role); }
        if let Some(effort) = choices.effort {
            check_effort(&reg, &effort)?;
            if harness != OMP { return fail(Errc::Unsupported, "Start the session to load its effort choices"); }
            let executable = match &config.executable {
                Some(executable) => Some(executable.clone()),
                None => self.config().load()?.harness.executables.remove(harness),
            };
            let launch = omp_launch(Some(config.cwd.clone()), executable);
            let omp = omp_probe(&launch);
            let model = if let Some(role) = &config.model_role {
                let (roles, _) = omp_roles(&launch, true, None).await?;
                Some(role_pick(&roles, role.clone())?.model)
            } else if config.model.is_some() {
                config.model.clone()
            } else {
                let (roles, project_default) = omp_roles(&launch, true, None).await?;
                if project_default {
                    Some(role_pick(&roles, "default".into())?.model)
                } else {
                    omp.session_model().await?.0
                }
            };
            check_model_effort(&draft_catalog(&omp).await?, model.as_deref(), &effort)?;
            // Freeze the resolved model so a role/default change between validation
            // and launch cannot silently apply this effort to a different model.
            config.model = model;
            config.effort = Some(effort);
        }
        if let Some(mode) = choices.mode {
            if config.delegated_access.is_some() { return fail(Errc::PermissionDenied, "Chat mode is fixed for delegated sessions"); }
            config.mode = Some(parse_mode(&mode)?);
        }
        if let Some(mode) = choices.permission {
            if config.delegated_access.is_some() { return fail(Errc::PermissionDenied, "Delegated access is fixed by its grant"); }
            check_permission(&reg, &mode)?;
            let pref = new_preference(mode);
            config.approval_mode = Some(pref.mode);
            config.approval_selection = Some(pref.selection);
        }
        Ok(())
    }

    pub(super) async fn resolve_launch_role(&self, harness: &str, config: &mut SessionConfig) -> Result<()> {
        let Some(role) = config.model_role.clone().filter(|_| config.model.is_none() && harness == OMP) else { return Ok(()); };
        let launch = omp_launch(Some(config.cwd.clone()), config.executable.clone());
        let (roles, _) = omp_roles(&launch, true, None).await?;
        let mut pick = role_pick(&roles, role)?;
        if config.effort.is_some() { pick.effort = config.effort.take(); }
        pick.apply(config);
        Ok(())
    }

    pub async fn session_controls(&self, session: Option<&str>, harness: Option<&str>, with_catalog: bool,
        draft_cwd: Option<PathBuf>, resolved_files: Option<OmpFiles>) -> Result<Controls>
    {
        let running = session.and_then(|id| self.binding(id));
        // The native mapper can write into the journal while it holds its own lock.
        // Read native state first instead of acquiring those locks in reverse order.
        let live_effective = running.as_deref().and_then(HarnessSession::effective_approval_mode);
        let settings = self.config().load()?;
        let project = |dom: Option<&Dom>| -> Result<_> {
            let root = dom.map(root).transpose()?;
            let harness = match root { Some(root) => root.str_attr(attr::HARNESS), None => harness }
                .ok_or_else(|| Error::new(Errc::InvalidArgument, "Choose a harness"))?;
            let reg = self.require_adapter(harness)?;
            let delegated_access = root.and_then(permission_ceiling);
            let override_pref = dom.and_then(journal_approval);
            let pref = override_pref.as_ref().or_else(|| settings.harness.approval_modes.get(harness));
            let permission = (delegated_access.is_none() && !reg.approval_modes.is_empty()).then(|| {
                // An unlaunched Antigravity process may use the agent's own default.
                if harness == "antigravity" && running.is_none() && pref.is_none() { return String::new(); }
                project_access(reg.adapter.as_ref(), reg.approval_modes, live_effective, running.is_some(), dom, pref)
            }).filter(|mode| !mode.is_empty());
            let read = |name| root.and_then(|root| root.str_attr(name)).filter(|s| !s.is_empty()).map(str::to_owned);
            Ok((harness.to_owned(), reg, delegated_access, override_pref.is_some(), permission,
                root.and_then(ModelPick::read), read(attr::MODEL), read(attr::MODEL_ROLE), read(attr::EFFORT),
                root.and_then(|root| root.str_attr(attr::MODE)).and_then(SessionMode::parse).unwrap_or(SessionMode::Normal),
                with_catalog.then(|| read(attr::CWD)).flatten().map(PathBuf::from)))
        };
        let (harness, reg, delegated_access, has_permission_override, permission, pending, model, role, effort, mode, cwd) = match session {
            Some(id) => match self.library().live(id) {
                Some(live) => live.writer.with_dom(|dom| project(Some(dom)))?,
                None => project(Some(self.snapshot(id)?.as_ref()))?,
            },
            None => project(None)?,
        };
        let caps = reg.adapter.capabilities();
        let bound = running.is_some();
        let draft = session.is_none();
        let effort_supported = caps.effort;
        let plan_requires_ask = !caps.has(Feature::PlanMode);
        let plan_unavailable = if delegated_access.is_some() {
            Some("Chat mode is fixed for delegated sessions")
        } else if !draft && !bound {
            Some("Resume the session to change chat mode")
        } else if plan_requires_ask && !reg.approval_modes.contains(&crate::policy::ACCESS_DEFAULT) {
            Some("This harness cannot enforce Plan mode")
        } else if !draft && plan_requires_ask {
            crate::plan_access_block(false, reg.approval_modes, permission.as_deref().unwrap_or_default())
        } else {
            None
        };
        let (role_result, (mut models, model_unavailable), observed) = if with_catalog {
            let omp = (harness == OMP).then(|| omp_launch(if draft { draft_cwd } else { cwd }, settings.harness.executables.get(&harness).cloned()));
            let probe = omp.as_ref().filter(|_| draft).map(omp_probe);
            let role_files = if draft && harness == OMP { resolved_files } else { None };
            tokio::join!(async {
                match &omp { Some(launch) => omp_roles(launch, draft || bound, role_files).await, None => Ok((Vec::new(), false)) }
            }, async {
                let result = if caps.model_switch == ModelSwitch::Never && !effort_supported {
                    Ok(Vec::new())
                } else if let Some(running) = &running {
                    live_catalog(running.as_ref()).await
                } else if let Some(omp) = &probe {
                    draft_catalog(omp).await
                } else {
                    let models = self.0.sessions.locked().model_catalogs.get(&harness).cloned();
                    models.ok_or_else(|| Error::new(Errc::NotFound, "Start or resume a session to load its model choices."))
                };
                let (models, error) = catalog_result(result);
                if bound && !models.is_empty() { self.0.sessions.locked().model_catalogs.insert(harness.clone(), models.clone()); }
                (models, error)
            }, async {
                match &probe { Some(omp) => omp.session_model().await.unwrap_or_default(), None => (None, None) }
            })
        } else {
            (Ok((Vec::new(), false)), (Vec::new(), None), (None, None))
        };
        let (roles, role_models, roles_unavailable, project_default) = match role_result {
            Ok((roles, project_default)) => {
                // A successful empty RPC catalog is a real missing model, not a
                // reason to present role candidates as discovered choices.
                let missing_catalog = draft && harness == OMP && model_unavailable.is_none();
                if models.is_empty() && !bound && !missing_catalog {
                    models.extend(roles.iter().flat_map(|role| &role.candidates)
                        .filter_map(|selector| selector.model_name()).map(|id| ModelChoice {
                            id: id.to_owned(), name: id.to_owned(), efforts: Vec::new(),
                        }));
                    models.sort_by(|left, right| left.id.cmp(&right.id));
                    models.dedup_by(|left, right| left.id == right.id);
                }
                let role_models = roles.iter().filter_map(|assignment| {
                    let selector = assignment.candidates.first()?;
                    let model = selector.model_name()?.to_owned();
                    let effort = selector.thinking().map(str::to_owned);
                    Some((assignment.role.clone(), RoleModel { model, effort }))
                }).collect::<BTreeMap<_, _>>();
                (roles.into_iter().filter(|r| !r.candidates.is_empty()).map(|r| r.role).collect(), role_models, None, project_default)
            }
            Err(error) => (Vec::new(), BTreeMap::new(), Some(error.to_string()), false),
        };
        let model_pending = pending.is_some();
        let (model, role, effort) = match pending {
            Some(pick) => (Some(pick.model), pick.role, pick.effort),
            None if draft && project_default => {
                let default = role_models.get("default");
                (default.map(|choice| choice.model.clone()), None, default.and_then(|choice| choice.effort.clone()))
            }
            None if draft => {
                let default = role_models.get("default");
                let model = observed.0.or_else(|| default.map(|choice| choice.model.clone()));
                let effort = observed.1.or_else(|| default.filter(|choice| Some(choice.model.as_str()) == model.as_deref())
                    .and_then(|choice| choice.effort.clone()));
                (model, None, effort)
            }
            None => (model, role, effort),
        };
        Ok(Controls { harness, model, role, effort, effort_supported, mode: mode.as_str(), plan_requires_ask,
            plan_unavailable, permission, delegated_access, models, roles, role_models,
            permissions: if delegated_access.is_some() { &[] } else { reg.approval_modes }, bound,
            model_pending, permission_on_resume: !bound && has_permission_override, model_unavailable, roles_unavailable })
    }

    /// Serialize changes with binding retirement, resume and prompt dispatch. Journal policy,
    /// not the renderer's harness or current selection, authorizes each write.
    pub async fn set_session_control(&self, id: &str, selection: Selection) -> Result<Option<String>> {
        if let Selection::Mode(mode) = &selection {
            let dom = self.snapshot(id)?;
            if permission_is_locked(root(&dom)?) {
                return fail(Errc::PermissionDenied, "Chat mode is fixed for delegated sessions");
            }
            self.set_mode(id, parse_mode(mode)?).await?;
            return Ok(None);
        }
        let slot = self.slot(id)?;
        let _lane = slot.lane.write().await;
        if matches!(selection, Selection::Permission(_)) {
            let locked = match self.library().live(id) {
                Some(live) => live.writer.with_dom(|dom| root(dom).map(permission_is_locked))?,
                None => permission_is_locked(root(self.snapshot(id)?.as_ref())?),
            };
            if locked { return fail(Errc::PermissionDenied, "Delegated access is fixed by its grant"); }
        }
        let running = slot.binding();
        let (writer, dom) = match &running {
            Some(_) => {
                let (_, live) = self.running_journal(id, &slot)?;
                let dom = live.writer.with_dom(Dom::clone);
                (live.writer, dom)
            }
            None => {
                let open = self.open_session(id)?;
                if let Some(reason) = crate::session::recovery_block(open.recovery?.as_ref()) { return fail(Errc::Busy, reason); }
                (open.live.writer, open.dom)
            }
        };
        let root = root(&dom)?;
        let harness = root.str_attr(attr::HARNESS).ok_or_else(|| Error::new(Errc::NotFound, "Session has no recorded harness"))?;
        let reg = self.require_adapter(harness)?;
        match selection {
            Selection::Permission(mode) => {
                if permission_is_locked(root) { return fail(Errc::PermissionDenied, "Delegated access is fixed by its grant"); }
                check_permission(&reg, &mode)?;
                if !reg.adapter.capabilities().has(Feature::PlanMode) && root.str_attr(attr::MODE) == Some(SessionMode::Plan.as_str())
                    && let Some(reason) = crate::plan_access_block(false, reg.approval_modes, &mode)
                { return fail(Errc::PermissionDenied, reason); }
                if harness == "codex" && running.is_some() {
                    return fail(Errc::Unsupported, "Close the session to change the Codex preset, then resume.");
                }
                if let Some(running) = &running { idle(running.as_ref())?; }
                let pref = new_preference(mode);
                writer.commit(Draft::set(root.id, APPROVAL, approval_record(&pref)))?;
                if let Some(running) = &running && let Some(retirement) = self.retire(id, running) { retirement.await?; }
            }
            Selection::Model(model) => {
                check_model(&reg, &model)?;
                match running {
                    Some(running) => {
                        if reg.adapter.capabilities().model_switch == ModelSwitch::PerTurn { idle(running.as_ref())?; }
                        running.set_model(ModelSelection { model, role: None }).await?;
                        clear_if_set(writer.as_ref(), root, attr::MODEL_ROLE)?;
                        clear_if_set(writer.as_ref(), root, ROLE_NOTE)?;
                    }
                    None => writer.commit(Draft::set(root.id, NEXT_MODEL, ModelPick { model, role: None, effort: None }.record())).map(drop)?,
                }
            }
            Selection::Role(role) => {
                check_role(&reg, &role)?;
                if let Some(running) = &running { idle(running.as_ref())?; }
                let settings = self.config().load()?;
                let launch = omp_launch(root.str_attr(attr::CWD).map(PathBuf::from), settings.harness.executables.get(harness).cloned());
                let (roles, _) = omp_roles(&launch, running.is_some(), None).await?;
                match running {
                    Some(running) => {
                        let assignment = assignment(&roles, &role)?;
                        let picked = omgui_session::select_role(running.as_ref(), &reg.adapter.capabilities(), writer.as_ref(), root.id, &role, &assignment.candidates).await?;
                        writer.commit(Draft::set(root.id, ROLE_NOTE, role))?;
                        return Ok(picked.effort_error);
                    }
                    None => writer.commit(Draft::set(root.id, NEXT_MODEL, role_pick(&roles, role)?.record())).map(drop)?,
                }
            }
            Selection::ResetModel => clear_if_set(writer.as_ref(), root, NEXT_MODEL)?,
            Selection::Effort(effort) => {
                check_effort(&reg, &effort)?;
                let running = running.ok_or_else(|| Error::new(Errc::Closed, "Resume the session to change effort"))?;
                idle(running.as_ref())?;
                let models = live_catalog(running.as_ref()).await?;
                check_model_effort(&models, root.str_attr(attr::MODEL), &effort)?;
                running.set_effort(effort).await?;
            }
            Selection::Mode(_) => unreachable!("chat modes use the session mode transaction"),
        }
        Ok(None)
    }
}

fn assignment<'a>(roles: &'a [RoleAssignment], role: &str) -> Result<&'a RoleAssignment> {
    roles.iter().find(|assignment| assignment.role == role).ok_or_else(|| Error::new(Errc::NotFound, format!("OMP has no configured model role {role}")))
}

fn role_pick(roles: &[RoleAssignment], role: String) -> Result<ModelPick> {
    let candidate = assignment(roles, &role)?.candidates.first().ok_or_else(|| Error::new(Errc::NotFound, format!("No model is assigned to role {role}")))?;
    Ok(ModelPick { model: omgui_session::model_of(candidate)?.to_owned(), role: Some(role), effort: candidate.thinking().map(str::to_owned) })
}

fn clear_if_set(sink: &dyn PatchSink, root: &Node, name: &str) -> Result<()> {
    if root.attr(name).is_some() { sink.commit(Draft::clear(root.id, name))?; }
    Ok(())
}

pub(super) fn saved_launch_approval(config: &mut SessionConfig, dom: &Dom) {
    if config.approval_mode.is_none() && config.delegated_access.is_none() && let Some(pref) = journal_approval(dom) {
        config.approval_mode = Some(pref.mode);
        config.approval_selection = Some(pref.selection);
    }
}

pub(super) fn record_launch_approval(sink: &omgui_bus::SessionWriter, pref: Option<&ApprovalPreference>) -> Result<()> {
    if let Some(pref) = pref {
        let id = sink.with_dom(|dom| root(dom).map(|root| root.id))?;
        sink.commit(Draft::set(id, APPROVAL, approval_record(pref)))?;
    }
    Ok(())
}

pub(super) fn launch_approval(config: &SessionConfig) -> Option<ApprovalPreference> {
    if config.delegated_access.is_some() { return None; }
    Some(ApprovalPreference { mode: config.approval_mode.clone()?, selection: config.approval_selection.clone().unwrap_or_default() })
}

pub(super) fn apply_pending_model(config: &mut SessionConfig, dom: &Dom) -> bool {
    if config.model.is_some() { return false; }
    let Some(pick) = dom.root().and_then(ModelPick::read) else { return false; };
    pick.apply(config);
    true
}

pub(super) fn finish_pending_model(sink: &omgui_bus::SessionWriter, selected_role: Option<&str>) -> Result<()> {
    let (id, had_role, had_note) = sink.with_dom(|dom| root(dom).map(|root| {
        (root.id, root.attr(attr::MODEL_ROLE).is_some(), root.attr(ROLE_NOTE).is_some())
    }))?;
    match selected_role {
        Some(role) => { sink.commit(Draft::set(id, attr::MODEL_ROLE, role))?; }
        None if had_role => { sink.commit(Draft::clear(id, attr::MODEL_ROLE))?; }
        None => {}
    }
    if had_note { sink.commit(Draft::clear(id, ROLE_NOTE))?; }
    sink.commit(Draft::clear(id, NEXT_MODEL)).map(drop)
}

pub(super) fn prepare_role_note(sink: &omgui_bus::SessionWriter, prompt: &mut omgui_contracts_harness::Prompt) -> Option<omgui_core::NodeId> {
    let (id, note) = sink.with_dom(|dom| {
        let root = dom.root()?;
        Some((root.id, role_note(root.str_attr(ROLE_NOTE)?)))
    })?;
    prompt.text = format!("{note}\n\n{}", prompt.text);
    Some(id)
}

pub(super) fn finish_role_note(sink: &omgui_bus::SessionWriter, root: omgui_core::NodeId) -> Result<()> {
    sink.commit(Draft::clear(root, ROLE_NOTE)).map(drop)
}
