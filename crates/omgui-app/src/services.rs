use std::path::PathBuf;
use std::sync::Arc;

use omgui_bus::{JournalOptions, Store};
use omgui_bus_api::NodeKey;
use omgui_contracts_base::Summarize;
use omgui_harness_omp::{OmpProgram, OneShot};
use omgui_contracts_harness::registry::HarnessEnv;
use crate::HARNESSES;
use omgui_projects::Summarizers;
use omgui_session::{hooks::SMALL_MODEL, library::Library};
use omgui_util_api::error::Result;
use omgui_util_api::LockExt;

use crate::Application;

impl Application {
    pub fn load(data: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&data)?;
        let (identity, _) = omgui_trust::load_app_identity(&data)?;
        let key = identity.public_key();
        let application = Self::open_local(data, key.into(), key.to_string())?;
        application.refresh_harnesses()?;
        Ok(application)
    }

    pub fn refresh_harnesses(&self) -> Result<String> {
        let mut registered = self.0.configured_executables.locked();
        let mut settings = self.config().load()?.harness;
        let acp = omgui_harness_acp::BACKEND.id;
        if !settings.executables.contains_key(acp)
            && let Some(program) = omgui_harness_acp::detected_acp_executable()
        {
            settings.executables.insert(acp.to_owned(), program);
        }
        if registered.as_ref() != Some(&settings.executables) {
            let env = HarnessEnv {
                node: self.node().to_owned(),
                omp_dir: self.data_dir().join("omp"),
                agy_rate_dir: omgui_harness_antigravity::default_dir(),
            };
            for harness in HARNESSES.entries {
                let executable = settings.executables.get(harness.id);
                if registered.as_ref().is_none_or(|previous| previous.get(harness.id) != executable) {
                    self.register_adapter((harness.build)(&env, executable.cloned()), harness.traits.approval_modes);
                }
            }
            *registered = Some(settings.executables);
        }
        Ok(settings.default)
    }

    pub fn open_local(data: PathBuf, key: NodeKey, node: String) -> Result<Self> {
        let peer = omgui_p2p::NodeSlot::default();
        let store = Store::new(data.join("sessions"), JournalOptions::default())?;
        let library = Arc::new(Library::new(store, key, Arc::new(peer.authorizer())));
        Ok(Self::with_peer_slot(library, data, node, peer))
    }

    pub(super) fn small_model(&self) -> Summarize {
        let config = self.config().load().ok();
        let executable = config.and_then(|cfg| cfg.harness.executables.get(omgui_harness_omp::HARNESS).cloned());
        let path = executable.unwrap_or_else(|| PathBuf::from("omp"));
        small_model_summarizers(OneShot::with_program(OmpProgram::from(path), self.data_dir().to_owned()))(Some(SMALL_MODEL)).0
    }
}

pub fn small_model_summarizers(oneshot: OneShot) -> Summarizers {
    Arc::new(move |model| {
        let model = oneshot.pick(model).to_owned();
        let name = model.trim_start_matches('@').to_owned();
        let oneshot = oneshot.clone().with_model(model.clone());
        let oneshot = if model.starts_with('@') { oneshot.with_thinking("low") } else { oneshot };
        (oneshot.summarize(), Some(name))
    })
}
