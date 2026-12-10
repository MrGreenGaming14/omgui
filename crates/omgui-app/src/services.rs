use std::path::PathBuf;
use std::sync::Arc;

use omgui_bus::{JournalOptions, NodeKey, Store};
use omgui_contracts_base::Summarize;
use omgui_harness::omp::{OmpProgram, OneShot};
use omgui_harness::registry::{HARNESSES, HarnessEnv};
use omgui_projects::Summarizers;
use omgui_session::{hooks::SMALL_MODEL, library::Library};
use omgui_util::error::Result;
use omgui_util::LockExt;

use crate::Application;

impl Application {
    /// Open a real data directory using the app's regular node identity, native
    /// adapter registry, configured executables, and session journal store.
    pub fn load(data: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&data)?;
        let (identity, _) = omgui_trust::load_app_identity(&data)?;
        let key = identity.public_key();
        let application = Self::open_local(data, key.into(), key.to_string())?;
        application.refresh_harnesses()?;
        Ok(application)
    }

    /// Reload executable overrides for local launches and detection without replacing live bindings.
    /// Returns the saved default, which is independent of whether its executable is available.
    pub fn refresh_harnesses(&self) -> Result<String> {
        let mut registered = self.0.configured_executables.locked();
        let mut settings = self.config().load()?.harness;
        // Unlike the single-program defaults, ACP chooses between two programs on PATH.
        let acp = omgui_harness::acp::HARNESS;
        if !settings.executables.contains_key(acp)
            && let Some(program) = omgui_harness::registry::detected_acp_executable()
        {
            settings.executables.insert(acp.to_owned(), program);
        }
        if registered.as_ref() != Some(&settings.executables) {
            let env = HarnessEnv {
                node: self.node().to_owned(),
                omp_dir: self.data_dir().join("omp"),
                agy_rate_dir: omgui_harness::antigravity::default_dir(),
            };
            for harness in HARNESSES {
                let executable = settings.executables.get(harness.id);
                if registered.as_ref().is_none_or(|previous| previous.get(harness.id) != executable) {
                    self.register_adapter((harness.build)(&env, executable.cloned()), harness.traits.approval_modes);
                }
            }
            *registered = Some(settings.executables);
        }
        Ok(settings.default)
    }

    /// Desktop clients may load node identity themselves to present recovery warnings.
    pub fn open_local(data: PathBuf, key: NodeKey, node: String) -> Result<Self> {
        let peer = omgui_p2p::NodeSlot::default();
        let store = Store::new(data.join("sessions"), JournalOptions::default())?;
        let library = Arc::new(Library::new(store, key, Arc::new(peer.authorizer())));
        Ok(Self::with_peer_slot(library, data, node, peer))
    }

    pub(super) fn small_model(&self) -> Summarize {
        let config = self.config().load().ok();
        let executable = config.and_then(|cfg| cfg.harness.executables.get(omgui_harness::omp::HARNESS).cloned());
        let path = executable.unwrap_or_else(|| PathBuf::from("omp"));
        small_model_summarizers(OneShot::with_program(OmpProgram::from(path), self.data_dir().to_owned()))(Some(SMALL_MODEL)).0
    }
}

/// Background calls through a role alias request low thinking; a concrete
/// model keeps the effort named in its selector.
pub fn small_model_summarizers(oneshot: OneShot) -> Summarizers {
    Arc::new(move |model| {
        let model = oneshot.pick(model).to_owned();
        let name = model.trim_start_matches('@').to_owned();
        let oneshot = oneshot.clone().with_model(model.clone());
        let oneshot = if model.starts_with('@') { oneshot.with_thinking("low") } else { oneshot };
        (oneshot.summarize(), Some(name))
    })
}
