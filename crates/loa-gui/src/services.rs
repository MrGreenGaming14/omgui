//! The library handles built once at boot: node identity, storage, the session library, the
//! harnesses and the model backend.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use loa_bus::{Authorize, Bus, JournalOptions, NodeKey, SessionId, Store};
use loa_contracts::harness::{Adapter, Availability, AvailabilityStatus, HarnessTraits};
use loa_core::{Dom, Draft};
use loa_harness::account_support::SystemUrlOpener;
use loa_harness::omp::OneShot;
use loa_harness::omp::account::{OmpAccount, OmpLaunch, OmpService, OmpSettingsValidator};
use loa_harness::registry::{self, HARNESSES, HarnessEnv};
use loa_models::service::{Backend, FilesSource, OMP};
use loa_projects::Summarizers;
use loa_session::library::Library;
use loa_settings::app::ConfigStore;
use loa_settings::models::login::UrlOpener;
use loa_trust::{KeySource, NodeIdentity, load_app_identity};
use loa_util::RwLockExt;
use loa_util::error::{Errc, Error, Result};

/// Picker note while a harness's probe hasn't answered.
pub const CHECKING: &str = "checking…";

/// This node: its identity, grants and MCP client.
pub struct NodeServices {
    pub identity: NodeIdentity,
    /// Public key as text, written to `<session node>`.
    pub key: String,
    pub label: String,
    pub key_source: KeySource,
    pub peer_access: Arc<PeerAccess>,
    pub grants: Arc<loa_trust::GrantStore>,
    pub mcp: loa_mcp::Manager,
}

impl NodeServices {
    pub fn open(identity: NodeIdentity, label: String, key_source: KeySource, data: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(data).map_err(|error| format!("Can't create the data directory {}: {error}", data.display()))?;
        let grants_path = data.join("grants.db");
        let grants = loa_trust::GrantStore::open(&grants_path).map_err(|error| format!("Can't open the grant store {}: {error}", grants_path.display()))?;
        let mcp = loa_mcp::Manager::new(loa_mcp::Options::default()).map_err(|error| format!("Can't set up the MCP client: {error}"))?;
        let key = identity.public_key().to_string();
        Ok(Self { identity, key, label, key_source, peer_access: Arc::new(PeerAccess::default()), grants: Arc::new(grants), mcp })
    }

    pub fn bus_key(&self) -> NodeKey { self.identity.public_key().into() }
}

/// Where the app keeps its data.
#[derive(Clone, Debug)]
pub struct Dirs {
    pub data: PathBuf,
    pub sessions: PathBuf,
    pub omp: PathBuf,
}

impl Dirs {
    pub fn new(data: PathBuf) -> Self { Self { sessions: data.join("sessions"), omp: data.join("omp"), data } }
}

/// The access check every session writer asks about peer requests; refuses all until set.
#[derive(Default)]
pub struct PeerAccess(RwLock<Option<Arc<dyn Authorize>>>);

impl PeerAccess {
    pub fn set(&self, authorize: Arc<dyn Authorize>) { *self.0.write_ok() = Some(authorize) }
}

impl Authorize for PeerAccess {
    fn authorize(&self, session: &SessionId, requester: &NodeKey, draft: &Draft, dom: &Dom) -> Result<()> {
        match self.0.read_ok().clone() {
            Some(authorize) => authorize.authorize(session, requester, draft, dom),
            None => Err(Error::new(Errc::PermissionDenied, "this node has issued no grants")),
        }
    }
}

/// One harness as the pickers list it.
pub struct Harness {
    pub id: String,
    pub label: String,
    pub adapter: Arc<dyn Adapter>,
    pub available: bool,
    pub detail: Option<String>,
    pub executable: Option<PathBuf>,
    pub configured: Option<PathBuf>,
    pub availability: Option<Availability>,
    pub traits: HarnessTraits,
    pub program: &'static str,
}

/// Every harness the app knows, in display order.
#[derive(Default)]
pub struct Harnesses {
    pub list: Vec<Harness>,
}

impl Harnesses {
    pub fn add(&mut self, harness: Harness) {
        match self.list.iter_mut().find(|listed| listed.id == harness.id) {
            Some(listed) => *listed = harness,
            None => self.list.push(harness),
        }
    }

    /// Records what harness `id`'s probe found.
    pub fn set_availability(&mut self, id: &str, availability: Availability) {
        let Some(harness) = self.list.iter_mut().find(|harness| harness.id == id) else { return };
        if availability.status != AvailabilityStatus::Unknown {
            harness.available = availability.is_ready();
            harness.executable.clone_from(&availability.executable);
        }
        harness.detail.clone_from(&availability.detail);
        harness.availability = Some(availability);
    }

    pub fn get(&self, id: &str) -> Option<&Harness> { self.list.iter().find(|harness| harness.id == id) }
    pub fn adapter(&self, id: &str) -> Option<Arc<dyn Adapter>> { self.get(id).map(|harness| Arc::clone(&harness.adapter)) }
    pub fn runnable(&self, id: &str) -> Option<Arc<dyn Adapter>> { self.get(id).filter(|harness| harness.available).map(|harness| Arc::clone(&harness.adapter)) }
    pub fn traits(&self, id: &str) -> HarnessTraits { self.get(id).map(|harness| harness.traits).unwrap_or_default() }
    pub fn label<'a>(&'a self, id: &'a str) -> &'a str { self.get(id).map_or(id, |harness| harness.label.as_str()) }
    /// The harness with model roles (omp); empty when none is compiled in.
    pub fn roles_id(&self) -> &str { self.list.iter().find(|harness| harness.traits.has_roles).map_or("", |harness| harness.id.as_str()) }

    /// The first harness with model roles when it can run, else the first that can.
    pub fn default_id(&self) -> Option<String> {
        let available = || self.list.iter().filter(|harness| harness.available);
        available().find(|harness| harness.traits.has_roles).or_else(|| available().next()).map(|harness| harness.id.clone())
    }

    /// Every harness of the table on its default executable.
    pub fn detect(node: &str, omp_dir: &Path) -> Self {
        let mut harnesses = Self::default();
        for row in HARNESSES {
            harnesses.register(row, &env(node, omp_dir), None);
        }
        harnesses
    }

    /// Lists `adapter` as `label`; a harness of the table gets its traits and default program.
    pub fn add_adapter(&mut self, adapter: Arc<dyn Adapter>, label: &str, available: bool, detail: Option<String>, executable: Option<PathBuf>) {
        let id = adapter.harness().to_owned();
        let known = registry::find(&id);
        let (traits, program) = (known.map(|row| row.traits).unwrap_or_default(), known.map_or("", |row| row.program));
        self.add(Harness { id, label: label.to_owned(), adapter, available, detail, executable, configured: None, availability: None, traits, program });
    }

    /// (Re)registers the known harness `id` running `executable`, or its default; `false` for an unknown id.
    pub fn set_executable(&mut self, id: &str, executable: Option<PathBuf>, node: &str, omp_dir: &Path) -> bool {
        let Some(row) = registry::find(id) else { return false };
        self.register(row, &env(node, omp_dir), executable);
        true
    }

    /// Registers each known harness of `[harness] executables` on its executable.
    pub fn set_executables<'a>(&mut self, executables: &'a BTreeMap<String, PathBuf>, node: &str, omp_dir: &Path) -> Vec<&'a str> {
        executables.iter().filter(|(id, executable)| self.set_executable(id, Some((*executable).clone()), node, omp_dir)).map(|(id, _)| id.as_str()).collect()
    }

    fn register(&mut self, row: &registry::Harness, env: &HarnessEnv, executable: Option<PathBuf>) {
        let default = row.program.split_whitespace().next().map(PathBuf::from);
        let program = executable.clone().or(default).filter(|_| !row.traits.server_url);
        let found = program.as_deref().and_then(loa_util::exec::which);
        self.add_adapter((row.build)(env, executable.clone()), row.label, found.is_some(), Some(CHECKING.to_owned()), found);
        if let Some(harness) = self.list.iter_mut().find(|harness| harness.id == row.id) {
            harness.configured = executable;
        }
    }
}

fn env(node: &str, omp_dir: &Path) -> HarnessEnv { HarnessEnv { node: node.to_owned(), omp_dir: omp_dir.to_owned() } }

/// The model screens' backend parts: omp from `launch`, and every other compiled-in harness's account.
pub fn models_parts(launch: OmpLaunch, harnesses: &Harnesses) -> loa_models::service::Parts {
    let rpc = Arc::new(OmpService::new(launch.clone()));
    let omp_account = Arc::new(OmpAccount { rpc: rpc.clone(), opener: Arc::new(SystemUrlOpener), launch: launch.clone() });
    let accounts = HARNESSES.iter().filter(|row| row.id != OMP).filter_map(|row| (row.account)(harnesses.get(row.id).and_then(|harness| harness.executable.clone()))).collect();
    loa_models::service::Parts { rpc, omp_account, validator: Arc::new(OmpSettingsValidator::new(launch.executable.clone())), files: FilesSource::Resolve(Arc::new(launch)), harnesses: accounts }
}

/// The small model: `omp -p` on the given model, `@smol` by default.
pub fn small_model(oneshot: OneShot) -> Summarizers {
    Arc::new(move |model| {
        let model = oneshot.pick(model).to_owned();
        let name = model.trim_start_matches('@').to_owned();
        (oneshot.clone().with_model(model).summarize(), Some(name))
    })
}

/// Everything the app builds on, made once at boot.
pub struct Services {
    pub node: NodeServices,
    pub dirs: Dirs,
    /// `<data>/config.toml`; each feature saves only the table it owns.
    pub config: ConfigStore,
    /// The folder the app was launched in.
    pub workspace: PathBuf,
    pub library: Arc<Library>,
    pub harnesses: Harnesses,
    pub models: Backend,
    /// Writes digests and compaction summaries.
    pub summarizer: Summarizers,
    pub home: PathBuf,
    pub opener: Arc<dyn UrlOpener>,
    /// The omp executable `omp usage` runs.
    pub omp: PathBuf,
    /// The running peer node.
    pub peer: loa_p2p::NodeSlot,
}

/// What [`Services::assemble`] takes besides the node and folders; tests pass offline ones.
pub struct Parts {
    pub harnesses: Harnesses,
    pub models: loa_models::service::Parts,
    pub summarizer: Summarizers,
    pub home: PathBuf,
    pub opener: Arc<dyn UrlOpener>,
    pub omp: PathBuf,
}

impl Services {
    /// This machine's services, with warnings to show.
    pub fn load() -> Result<(Self, Vec<String>), String> {
        let mut warnings = Vec::new();
        let dirs = Dirs::new(loa_util::fs::data_dir("loa").unwrap_or_else(|| std::env::temp_dir().join("loa")));
        let (identity, source) = match load_app_identity(&dirs.data) {
            Ok(loaded) => loaded,
            Err(error) => {
                warnings.push(format!("Neither the OS keychain nor the key file works ({error}); this node uses a temporary key until restart"));
                let identity = NodeIdentity::generate().map_err(|error| format!("Can't create a node key: {error}"))?;
                (identity, KeySource::Memory { reason: error.to_string() })
            }
        };
        let node = NodeServices::open(identity, hostname(), source, &dirs.data)?;
        let workspace = starting_folder(std::env::args().nth(1), std::env::temp_dir());
        let mut harnesses = Harnesses::detect(&node.key, &dirs.omp);
        if let Ok(config) = ConfigStore::in_dir(&dirs.data).load() {
            harnesses.set_executables(&config.harness.executables, &node.key, &dirs.omp);
        }
        let executable = |id: &str| harnesses.get(id).and_then(|harness| harness.executable.clone());
        let launch = OmpLaunch { executable: executable(harnesses.roles_id()).unwrap_or_else(|| OmpLaunch::default().executable), cwd: Some(workspace.clone()), env: Vec::new() };
        let models = models_parts(launch, &harnesses);
        let summarizer = small_model(OneShot::new(executable("omp").unwrap_or_else(|| PathBuf::from("omp")), dirs.data.clone()));
        let home = loa_util::fs::home().unwrap_or_else(|| PathBuf::from("."));
        let parts = Parts { harnesses, models, summarizer, home, opener: Arc::new(SystemUrlOpener), omp: PathBuf::from("omp") };
        Ok((Self::assemble(node, dirs, workspace, parts)?, warnings))
    }

    /// Services over explicit parts, launched in `workspace`.
    pub fn assemble(node: NodeServices, dirs: Dirs, workspace: PathBuf, parts: Parts) -> Result<Self, String> {
        let store = Store::new(&dirs.sessions, JournalOptions::default()).map_err(|error| format!("Can't open the session store {}: {error}", dirs.sessions.display()))?;
        let library = Arc::new(Library::new(store, Arc::new(Bus::new()), node.bus_key(), Arc::clone(&node.peer_access) as Arc<dyn Authorize>));
        let Parts { harnesses, models, summarizer, home, opener, omp } = parts;
        let config = ConfigStore::in_dir(&dirs.data);
        Ok(Self { node, dirs, config, workspace, library, harnesses, models: Backend::new(models), summarizer, home, opener, omp, peer: loa_p2p::NodeSlot::default() })
    }
}

/// Name of this machine.
pub fn hostname() -> String {
    ["/proc/sys/kernel/hostname", "/etc/hostname"]
        .into_iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .chain(["HOSTNAME", "COMPUTERNAME"].into_iter().filter_map(|key| std::env::var(key).ok()))
        .map(|name| name.trim().to_owned())
        .find(|name| !name.is_empty())
        .unwrap_or_else(|| "this device".to_owned())
}

/// The folder given as the first argument, else the temp folder.
pub fn starting_folder(arg: Option<String>, temp: PathBuf) -> PathBuf {
    arg.map(PathBuf::from).filter(|path| path.is_dir()).and_then(|path| path.canonicalize().ok()).unwrap_or(temp)
}
