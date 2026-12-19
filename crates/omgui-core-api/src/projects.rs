use crate::{Dom, Draft, ElementKind, NodeId, Patch, attr};
use omgui_util_api::error::Result;
use std::collections::HashMap;
use std::sync::Arc;

pub trait ProjectSessions: Send + Sync {
    fn load(&self, id: &str) -> Result<Arc<Dom>>;
    fn commit(&self, id: &str, draft: Draft) -> Result<Patch>;
    fn native_sessions(&self, harness: &str) -> Result<HashMap<String, String>>;
    fn project_members(&self, project: Option<&str>) -> Result<Vec<Arc<ProjectMember>>>;
    fn visit_project(&self, project: &str, visit: &mut dyn FnMut(&Arc<ProjectMember>, &Dom)) -> Result<()>;
}

pub struct ProjectMember {
    pub id: String,
    pub root: NodeId,
    pub project: String,
    pub cwd: Option<String>,
    pub created: i64,
    pub last_active: i64,
}

impl ProjectMember {
    pub fn from_dom(dom: &Dom) -> Option<Self> {
        let root = dom.root()?;
        let project = root.str_attr(attr::PROJECT).filter(|p| !p.trim().is_empty())?;
        let id = root.str_attr(attr::ID)?;
        let created = root.int_attr(attr::CREATED).unwrap_or(0);
        let turns = dom.children_of_kind(root.id, ElementKind::Turn);
        let last_active = turns.flat_map(|t| [t.int_attr(attr::STARTED), t.int_attr(attr::ENDED)]).flatten().fold(created, i64::max);
        let cwd = root.str_attr(attr::CWD).map(str::to_owned);
        Some(Self { id: id.to_owned(), root: root.id, project: project.to_owned(), cwd, created, last_active })
    }
}
