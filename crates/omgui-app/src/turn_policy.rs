use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use omgui_bus::SessionWriter;
use omgui_contracts_harness::{ContextDelivery, Feature, HarnessSession, Prompt, SessionConfig};
use omgui_core::{Dom, ElementKind, NodeId, attr};
use omgui_harness::omp::mapper::latest_commands;
use omgui_projects::Summarizers;
use omgui_session::hooks::{self, Advisor, SMALL_MODEL, TurnHooks};
use omgui_settings::app::{InteropSettings, SessionHook};
use omgui_util::LockExt;

use crate::{AppEvent, Application};

#[derive(Default)]
pub(super) struct TurnPolicy {
    pub(super) hooks: TurnHooks,
    epoch: u64,
    latest_review: Option<NodeId>,
    reported_failure: bool,
}

impl Application {
    /// Override the home folder and one-shot client used by rules, the advisor and compaction.
    pub fn configure_session_services(&self, home: PathBuf, summarizers: Summarizers) {
        *self.0.session_services.locked() = Some((home, summarizers));
    }

    fn rules(&self, cwd: &Path) -> Option<String> {
        let home = self.0.session_services.locked().as_ref().map(|(home, _)| home.clone());
        let home = home.or_else(omgui_util::fs::home).unwrap_or_default();
        hooks::rules_context(&hooks::discover_rules(cwd, &home))
    }

    fn turn_settings(&self, harness: &str) -> Option<InteropSettings> {
        if self.adapter(harness)?.capabilities().has(Feature::AdvisorRules) { return None; }
        self.config().load().ok().map(|config| config.interop)
    }

    pub(super) fn create_turn_hooks(&self, harness: &str, config: &mut SessionConfig) -> TurnHooks {
        if config.delegated_access.is_none() && harness != "opencode"
            && self.adapter(harness).is_some_and(|adapter| adapter.capabilities().context_delivery.contains(&ContextDelivery::SystemPrompt))
            && self.turn_settings(harness).is_some_and(|settings| settings.hook(harness, SessionHook::Rules))
            && let Some(rules) = self.rules(&config.cwd)
        {
            return TurnHooks::start(config, rules);
        }
        TurnHooks::default()
    }

    pub(super) fn before_turn(&self, running: &dyn HarnessSession, dom: &SessionWriter, policy: &Mutex<TurnPolicy>, prompt: &mut Prompt) {
        let (delegated, cwd, native) = dom.with_dom(|dom| {
            let root = dom.root();
            (root.is_some_and(|root| root.attr(attr::DELEGATED_ACCESS).is_some()),
                root.and_then(|root| root.str_attr(attr::CWD)).map(PathBuf::from), native_command(dom, &prompt.text))
        });
        if delegated || native { return; }
        let harness = running.harness();
        let settings = self.turn_settings(harness);
        let inject = settings.as_ref().is_some_and(|settings| settings.hook(harness, SessionHook::Rules));
        let advisor = settings.as_ref().is_some_and(|settings| settings.hook(harness, SessionHook::Advisor));
        let rules = inject.then(|| cwd.as_deref().and_then(|cwd| self.rules(cwd)));
        policy.locked().hooks.before_turn(rules, advisor, &mut prompt.text);
    }

    pub(super) fn observe_advisor(&self, id: &str, running: &Arc<dyn HarnessSession>, writer: &Arc<SessionWriter>, turn: NodeId) {
        let harness = running.harness();
        let Some(settings) = self.turn_settings(harness).filter(|settings| settings.hook(harness, SessionHook::Advisor)) else { return; };
        let Some(policy) = self.turn_policy(id, running) else { return; };
        let (epoch, review) = {
            let mut state = policy.locked();
            if state.latest_review == Some(turn) { return; }
            let rules = state.hooks.rules().filter(|_| settings.hook(harness, SessionHook::Rules));
            let Some(review) = writer.with_dom(|dom| {
                if dom.root()?.attr(attr::DELEGATED_ACCESS).is_some() { return None; }
                Advisor::prepare(dom, turn, rules)
            }) else { return; };
            state.latest_review = Some(turn);
            (state.epoch, review)
        };
        let client = self.0.session_services.locked().as_ref().map(|(_, client)| client.clone());
        let model = client.map_or_else(|| self.small_model(), |client| client(Some(SMALL_MODEL)).0);
        let app = Arc::downgrade(&self.0);
        let writer = Arc::downgrade(writer);
        let running = Arc::downgrade(running);
        let id = id.to_owned();
        tokio::spawn(async move {
            let result = review.review(model).await;
            let (Some(app), Some(writer), Some(running)) = (app.upgrade().map(Application), writer.upgrade(), running.upgrade()) else { return; };
            let Some(current) = app.turn_policy(&id, &running) else { return; };
            if !Arc::ptr_eq(&current, &policy) || !app.turn_settings(harness).is_some_and(|settings| settings.hook(harness, SessionHook::Advisor)) { return; }
            let mut state = current.locked();
            if state.epoch != epoch { return; }
            let (exists, latest) = writer.with_dom(|dom| {
                let latest = dom.root().and_then(|root| dom.children_of_kind(root.id, ElementKind::Turn).last()).is_some_and(|last| last.id == turn);
                (dom.get(turn).is_some(), latest)
            });
            if !exists { return; }
            let message = match result {
                Ok(Some(note)) => {
                    let error = hooks::record_note(writer.as_ref(), turn, &note).err();
                    if latest { state.hooks.advise(note); }
                    error.map(|error| format!("Can't record the advisor's note: {error}"))
                }
                Err(error) if !std::mem::replace(&mut state.reported_failure, true) => Some(format!("The advisor failed: {error}")),
                _ => None,
            };
            if let Some(message) = message { app.publish(AppEvent::Problem { session: id, message }); }
        });
    }

    pub fn reset_turn_hooks(&self, harness: &str, hook: SessionHook) {
        for id in self.bindings() {
            let Some(running) = self.binding(&id).filter(|running| running.harness() == harness) else { continue; };
            let Some(policy) = self.turn_policy(&id, &running) else { continue; };
            let mut state = policy.locked();
            match hook {
                SessionHook::Rules => state.hooks.clear_rules(),
                SessionHook::Advisor => { state.epoch += 1; state.hooks.clear_note(); }
            }
        }
    }

    pub(super) fn clear_rewound_notes(&self, id: &str, running: &Arc<dyn HarnessSession>) {
        if let Some(policy) = self.turn_policy(id, running) {
            let mut policy = policy.locked();
            policy.epoch += 1;
            policy.hooks.clear_note();
        }
    }
}

/// Whether the prompt is an exact slash command the live harness advertises; such a prompt must
/// reach the harness verbatim instead of gaining a rules or advisor prefix.
fn native_command(dom: &Dom, text: &str) -> bool {
    let Some(name) = text.trim_start().strip_prefix('/').and_then(|text| text.split_whitespace().next()) else { return false; };
    let Some(protocol) = dom.root().and_then(|root| root.str_attr(attr::HARNESS)) else { return false; };
    if protocol == omgui_harness::acp::HARNESS || protocol == omgui_harness::antigravity::HARNESS {
        // ACP advertises exact command names, without aliases.
        return omgui_harness::acp::latest_commands(dom)
            .is_some_and(|list| list.iter().any(|command| command.get("name").and_then(serde_json::Value::as_str) == Some(name)));
    }
    if protocol != omgui_harness::omp::HARNESS { return false; }
    latest_commands(dom, NodeId::DOCUMENT).is_some_and(|list| {
        list.iter().any(|command| command.get("name").and_then(serde_json::Value::as_str) == Some(name)
            || command.get("aliases").and_then(serde_json::Value::as_array).is_some_and(|aliases| aliases.iter().any(|alias| alias.as_str() == Some(name))))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_core::{DomWriter, MemorySink};
    use omgui_harness::omp::{HARNESS, mapper::COMMANDS};
    use omgui_harness::acp;
    use serde_json::json;

    #[test]
    fn native_command_matches_exact_names_and_aliases_from_the_latest_advertisement() {
        let sink = MemorySink::new();
        let writer = DomWriter::new(&sink);
        let root = writer.insert(NodeId::DOCUMENT, ElementKind::Session, [
            (attr::ID, "local".into()), (attr::HARNESS, HARNESS.into()),
            (attr::NODE, "fixture".into()), (attr::CREATED, omgui_core::Value::from(1i64)),
        ], "").unwrap();
        let native = |text| sink.with_dom(|dom| native_command(dom, text));
        writer.ext(root, HARNESS, COMMANDS, json!({"commands":[
            {"name":"skill:docs/write","aliases":["write-docs"]}, {"aliases":["legacy"]}
        ]})).unwrap();
        for text in ["  /skill:docs/write here", "/write-docs", "/legacy"] {
            assert!(native(text), "{text}");
        }
        for text in ["write-docs", "/WRITE-DOCS", "/write-docs-extra", "/"] {
            assert!(!native(text), "{text}");
        }
        writer.ext(root, "acp", COMMANDS, json!({"commands":[{"name":"write-docs"}]})).unwrap();
        assert!(!native("/write-docs"));
        writer.ext(root, HARNESS, COMMANDS, json!({"availableCommands":[{"name":"write-docs"}]})).unwrap();
        assert!(native("/write-docs"));
        writer.ext(root, HARNESS, COMMANDS, json!({"commands": [], "availableCommands":[{"name":"write-docs"}]})).unwrap();
        assert!(!native("/write-docs"));
    }

    fn acp_fixture(harness: &str) -> (MemorySink, NodeId) {
        let sink = MemorySink::new();
        let writer = DomWriter::new(&sink);
        let root = writer.insert(NodeId::DOCUMENT, ElementKind::Session, [
            (attr::ID, "local".into()), (attr::HARNESS, harness.into()),
            (attr::NODE, "fixture".into()), (attr::CREATED, omgui_core::Value::from(1i64)),
        ], "").unwrap();
        (sink, root)
    }

    #[test]
    fn acp_native_commands_match_exact_advertised_names() {
        for harness in [acp::HARNESS, omgui_harness::antigravity::HARNESS] {
            let (sink, root) = acp_fixture(harness);
            let writer = DomWriter::new(&sink);
            let native = |text| sink.with_dom(|dom| native_command(dom, text));
            writer.ext(root, acp::HARNESS, COMMANDS, json!({"availableCommands":[
                {"name":"modern-web-guidance","description":"Modern web guidance"}
            ]})).unwrap();
            assert!(native("/modern-web-guidance"), "{harness}");
            assert!(native("  /modern-web-guidance extra"), "{harness}");
            for text in ["/modern", "/MODERN-WEB-GUIDANCE", "/guidance", "modern-web-guidance"] {
                assert!(!native(text), "{harness} {text}");
            }

            writer.ext(root, acp::HARNESS, COMMANDS, json!({"availableCommands":[]})).unwrap();
            assert!(!native("/modern-web-guidance"), "{harness}: a removed command is not native");
        }
    }

    #[tokio::test]
    async fn an_advertised_acp_command_bypasses_pending_project_rules() {
        use omgui_bus::NodeKey;
        use omgui_harness::testing::ScriptedAdapter;

        const ID: &str = "local";
        const COMMAND: &str = "  /modern-web-guidance extra";
        let data = tempfile::tempdir().unwrap();
        let app = Application::open_local(data.path().into(), NodeKey([1; 32]), "local".into()).unwrap();
        let adapter = ScriptedAdapter::new(acp::HARNESS);
        app.register_adapter(Arc::new(adapter.clone()), &[]);
        app.configure_session_services(data.path().into(), Arc::new(|_| panic!("the advisor is disabled")));
        app.config().edit(|config| {
            config.set_session_hook(acp::HARNESS, SessionHook::Rules, true);
            config.set_session_hook(acp::HARNESS, SessionHook::Advisor, false);
        }).unwrap();
        app.start(acp::HARNESS, SessionConfig { session_id: ID.into(), cwd: data.path().into(), ..Default::default() }).await.unwrap();

        let live = app.library().live(ID).unwrap();
        let root = live.writer.with_dom(|dom| dom.root().unwrap().id);
        let writer = DomWriter::new(&*live.writer);
        let rules = data.path().join(".omp/rules");
        std::fs::create_dir_all(&rules).unwrap();
        let rule = rules.join("formatting.md");
        std::fs::write(&rule, "Use tabs").unwrap();
        writer.ext(root, acp::HARNESS, COMMANDS, json!({"availableCommands":[{"name":"modern-web-guidance"}]})).unwrap();
        let prompt = |text: &str| Prompt { text: text.into(), ..Default::default() };
        app.send(ID, prompt(COMMAND)).await.unwrap();
        app.send(ID, prompt("/modern")).await.unwrap();

        std::fs::write(rule, "Use spaces").unwrap();
        writer.ext(root, acp::HARNESS, COMMANDS, json!({"availableCommands":[]})).unwrap();
        app.send(ID, prompt(COMMAND)).await.unwrap();

        let sent = adapter.seen().prompts;
        let [native, similar, removed] = sent.as_slice() else { panic!("expected three dispatched prompts, got {sent:?}") };
        assert_eq!(native, COMMAND);
        assert!(similar.contains("Use tabs") && similar.ends_with("\n\n/modern"), "{similar}");
        assert!(removed.contains("Use spaces") && removed.ends_with(COMMAND), "{removed}");
        app.shutdown().await.unwrap();
    }
}
