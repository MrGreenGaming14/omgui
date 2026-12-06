use std::cell::RefCell;
use std::path::PathBuf;
use std::time::SystemTime;

use omgui_settings::models::config::RoleAssignment;

pub type Roles = Vec<RoleAssignment>;

/// A session's model-role switch: the role waiting for the turn to end and the note it shows.
#[derive(Default)]
pub struct Role { pub pending: Option<(String, Option<String>)>, pub switching: bool, pub held: bool, pub note: Option<String> }

/// Where omp's config lives and the model roles last read from it.
#[derive(Default)]
pub struct Cache { pub config: Option<Result<PathBuf, String>>, pub roles: RefCell<Option<(SystemTime, Roles)>> }
