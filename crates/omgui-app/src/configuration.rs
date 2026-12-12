use std::path::PathBuf;
use std::sync::Arc;

use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{SessionConfig, UsageParent};
use omgui_core::{Dom, SessionMode, attr, schema::native_attr::OMP_SESSION_FILE};
use omgui_harness::omp::HARNESS as OMP;
use omgui_projects::{FileSettingsStore, LiveSessions, project_context};
use omgui_util::error::Error;

use crate::{AppEvent, Application};

pub(crate) fn supports_tokenmunchers_usage(harness: &str) -> bool {
    matches!(harness, omgui_harness::claude::HARNESS | omgui_harness::codex::HARNESS | omgui_harness::opencode::HARNESS)
}

impl Application {
    /// Resolve launch policy from caller selections, saved preferences and the session journal.
    /// The journal owns a resumed session's location and caps its delegated access. Native
    /// sessions otherwise keep their harness's saved model unless the caller picks a new one.
    pub fn session_config(&self, harness: &str, mut config: SessionConfig, dom: Option<&Dom>) -> SessionConfig {
        if config.node.is_empty() { config.node.clone_from(&self.0.node); }
        let root = dom.and_then(Dom::root);
        let read = |name| root.and_then(|root| root.str_attr(name));
        if let Some(cwd) = read(attr::CWD).filter(|cwd| !cwd.is_empty()) { config.cwd = PathBuf::from(cwd); }
        if let Some(project) = read(attr::PROJECT) { config.project = Some(project.to_owned()); }
        if let Some(access) = read(attr::DELEGATED_ACCESS) {
            let recorded = AccessLevel::parse(access).unwrap_or(AccessLevel::ReadOnly);
            config.delegated_access = Some(config.delegated_access.map_or(recorded, |requested| requested.min(recorded)));
            config.model = config.model.or_else(|| read(attr::MODEL).map(str::to_owned));
            config.effort = config.effort.or_else(|| read(attr::EFFORT).map(str::to_owned));
            config.named = true;
            config.usage_parent = read(attr::PARENT_SESSION).and_then(|parent| self.usage_parent(parent));
        }

        let delegated = config.delegated_access.is_some();
        if let Some(dom) = dom { crate::session_controls::saved_launch_approval(&mut config, dom); }
        let usage_supported = supports_tokenmunchers_usage(harness);
        config.tokenmunchers_usage = false;
        if (usage_supported || config.executable.is_none() || (!delegated && config.approval_mode.is_none()))
            && let Ok(saved) = self.config().load()
        {
            config.tokenmunchers_usage = usage_supported && saved.tokenmunchers_usage;
            let mut prefs = saved.harness;
            if !delegated && config.approval_mode.is_none()
                && let Some(pref) = prefs.approval_modes.remove(harness)
                && self.registered(harness).is_some_and(|reg| reg.approval_modes.contains(&pref.mode.as_str()))
            {
                config.approval_mode = Some(pref.mode);
                if config.approval_selection.is_none() && !pref.selection.is_empty() {
                    config.approval_selection = Some(pref.selection);
                }
            }
            if config.executable.is_none() { config.executable = prefs.executables.remove(harness); }
        }

        if delegated {
            config.approval_mode = None;
            config.approval_selection = None;
            if config.private_dir.is_none() { config.private_dir = Some(self.delegated_harness_dir(&config.session_id)); }
        } else {
            if config.mode.is_none() {
                let projected = read(attr::MODE).and_then(SessionMode::parse);
                config.mode = self.adapter(harness).and_then(|adapter| adapter.launch_session_mode(projected));
            }
            // An explicit model without a role is a new selection, not the journal's workflow.
            if harness == OMP && config.instructions.is_none() {
                let role = config.model_role.as_deref().or_else(|| {
                    if config.model.is_none() { read(attr::MODEL_ROLE) } else { None }
                });
                if let Some(role) = role {
                    config.instructions = Some(format!("The active model role is `{role}`. Follow the RULES.md section for that role."));
                }
            }
        }
        config
    }

    /// Attach the persisted context of a new project session before launching its adapter. Resumes
    /// do not re-inject project digests, and delegated children get only their assigned context.
    pub async fn add_project_context(&self, config: &mut SessionConfig) {
        if config.delegated_access.is_some() { return; }
        let Some(project) = &config.project else { return };
        let sessions = LiveSessions::new(Arc::clone(self.library()));
        let settings = FileSettingsStore::in_data_dir(self.data_dir());
        let (name, id) = (project.clone(), config.session_id.clone());
        let result = tokio::task::spawn_blocking(move || project_context(&sessions, &settings, &name, Some(&id), ""))
            .await.map_err(Error::from).and_then(|context| context);
        match result {
            Ok(Some(context)) => match &mut config.context {
                Some(caller) => {
                    caller.push_str("\n\n");
                    caller.push_str(&context);
                }
                none => *none = Some(context),
            },
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%project, %error, "can't build the project context");
                self.publish(AppEvent::Problem { session: config.session_id.clone(), message: format!("Can't build the context of project {project}: {error}") });
            }
        }
    }

    fn usage_parent(&self, id: &str) -> Option<UsageParent> {
        let read = |dom: &Dom| {
            let root = dom.root()?;
            Some(UsageParent {
                session_id: root.str_attr(attr::NATIVE_ID)?.to_owned(),
                session_file: root.str_attr(OMP_SESSION_FILE).filter(|file| !file.is_empty()).map(PathBuf::from),
            })
        };
        match self.library().live(id) {
            Some(live) => live.writer.with_dom(read),
            None => read(self.library().load(id).ok()?.as_ref()),
        }
    }

    pub fn delegated_harness_dir(&self, id: &str) -> PathBuf { self.data_dir().join("delegated-harness").join(id) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_bus::{Authorize, JournalOptions, NodeKey, SessionId, Store};
    use omgui_core::{Draft, ElementKind, NodeId, Value};
    use omgui_harness::{omp::{OmpAdapter, OmpAdapterConfig}, registry::OMP_APPROVAL_MODES};
    use omgui_session::library::Library;
    use omgui_settings::app::ApprovalPreference;
    use omgui_util::error::Result;

    struct Authorizer;

    impl Authorize for Authorizer {
        fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> { Ok(()) }
    }

    fn app() -> (tempfile::TempDir, Application) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("sessions"), JournalOptions::default()).unwrap();
        let library = Arc::new(Library::new(store, NodeKey([1; 32]), Arc::new(Authorizer)));
        let app = Application::new(library, dir.path().to_owned(), "test-node".to_owned());
        app.register_adapter(Arc::new(OmpAdapter::new(OmpAdapterConfig::new("test-node", dir.path().join("omp")))), OMP_APPROVAL_MODES);
        (dir, app)
    }

    fn journal(app: &Application, id: &str, mut attrs: Vec<(&str, Value)>) -> Dom {
        let writer = app.library().create(id).unwrap().writer;
        attrs.extend([(attr::ID, id.into()), (attr::HARNESS, OMP.into()), (attr::NODE, app.node().into()), (attr::CREATED, 1i64.into())]);
        writer.commit_if_revision(0, Draft::insert(NodeId::DOCUMENT, ElementKind::Session, attrs, "")).unwrap();
        writer.with_dom(Dom::clone)
    }

    #[test]
    fn tokenmunchers_usage_requires_opt_in_and_only_reaches_the_selected_adapters() {
        let (_dir, app) = app();
        let launch = |harness| app.session_config(harness, SessionConfig::default(), None).tokenmunchers_usage;
        assert!(!launch("claude-code"));
        app.config().edit(|saved| saved.tokenmunchers_usage = true).unwrap();
        for harness in ["claude-code", "codex", "opencode"] { assert!(launch(harness), "{harness}"); }
        for harness in ["omp", "antigravity"] { assert!(!launch(harness), "{harness}"); }
        app.config().edit(|saved| saved.tokenmunchers_usage = false).unwrap();
        assert!(!launch("opencode"));
    }

    #[test]
    fn workflow_instructions_follow_the_launch_role_not_a_previous_model_pick() {
        let (_dir, app) = app();
        let dom = journal(&app, "previous", vec![(attr::MODEL_ROLE, "DEEP".into()), (attr::MODEL, "old/model".into())]);
        let resumes = app.session_config(OMP, SessionConfig::default(), Some(&dom));
        assert_eq!(resumes.instructions.as_deref(), Some("The active model role is `DEEP`. Follow the RULES.md section for that role."));
        assert!(resumes.model.is_none(), "leave native model restoration to the adapter");

        let choices = SessionConfig { model: Some("new/model".into()), ..Default::default() };
        let replaced = app.session_config(OMP, choices.clone(), Some(&dom));
        assert_eq!(replaced.model.as_deref(), Some("new/model"));
        assert!(replaced.instructions.is_none());
        let choices = SessionConfig { model_role: Some("QUICK".into()), ..choices };
        assert!(app.session_config(OMP, choices.clone(), None).instructions.unwrap().contains("`QUICK`"));
        assert!(app.session_config("codex", choices, None).instructions.is_none());
    }

    #[test]
    fn approval_preferences_cannot_override_caller_selection_or_delegated_access() {
        let (_dir, app) = app();
        assert!(app.session_config(OMP, SessionConfig::default(), None).approval_mode.is_none());
        app.config().edit(|saved| {
            saved.harness.approval_modes.insert(OMP.into(), ApprovalPreference { mode: "yolo".into(), selection: "saved-picker".into() });
        }).unwrap();
        let normal = app.session_config(OMP, SessionConfig::default(), None);
        assert_eq!(normal.approval_selection.as_deref(), Some("saved-picker"));
        assert_eq!(normal.approval_mode.as_deref(), Some("yolo"));

        let options = SessionConfig { approval_mode: Some("always-ask".into()), approval_selection: Some("caller-picker".into()), ..Default::default() };
        let ordinary = app.session_config(OMP, options.clone(), None);
        assert_eq!(ordinary.approval_mode.as_deref(), Some("always-ask"));
        assert_eq!(ordinary.approval_selection.as_deref(), Some("caller-picker"));

        let child = journal(&app, "child", vec![(attr::DELEGATED_ACCESS, "ask".into()), (attr::MODEL, "child/model".into()), (attr::EFFORT, "low".into())]);
        let opts = SessionConfig { session_id: "child".into(), delegated_access: Some(AccessLevel::Full), effort: Some("high".into()), ..options };
        let delegated = app.session_config(OMP, opts, Some(&child));
        assert_eq!(delegated.delegated_access, Some(AccessLevel::Ask));
        assert_eq!(delegated.model.as_deref(), Some("child/model"));
        assert_eq!(delegated.effort.as_deref(), Some("high"));
        assert!(delegated.approval_mode.is_none() && delegated.approval_selection.is_none());
    }

    #[tokio::test]
    async fn project_context_reads_current_settings_without_replacing_caller_context_or_sharing_with_children() {
        let (dir, app) = app();
        let projects = dir.path().join("projects");
        std::fs::create_dir(&projects).unwrap();
        let path = projects.join("docs.json");
        std::fs::write(&path, r#"{"instructions":"Old project instructions"}"#).unwrap();
        let caller = SessionConfig { project: Some("docs".into()), context: Some("Caller context".into()), ..Default::default() };
        let mut first = caller.clone();
        app.add_project_context(&mut first).await;
        assert!(first.context.unwrap().contains("Old project instructions"));
        std::fs::write(&path, r#"{"instructions":"New project instructions"}"#).unwrap();
        let mut next = caller.clone();
        app.add_project_context(&mut next).await;
        assert_eq!(next.context.as_deref(), Some("Caller context\n\n# Project context: docs\n\n## Shared instructions\n\nNew project instructions\n"));

        let mut child = SessionConfig { delegated_access: Some(AccessLevel::ReadOnly), ..caller };
        app.add_project_context(&mut child).await;
        assert_eq!(child.context.as_deref(), Some("Caller context"));
    }
}
