use biscuit_auth::builder::{Term, int, string};
use crate::Resource;
use omgui_core_api::NodeId;

pub(crate) struct ResourceKind {
    pub name: &'static str,
    pub right: &'static str,
    covers: &'static str,
    pub build: fn(&[Term]) -> Option<Resource>,
}

pub(crate) const SANDBOX: &str = "node";

#[rustfmt::skip]
pub(crate) static KINDS: [ResourceKind; 8] = [
    ResourceKind { name: "session", right: "session_right", covers: "session(#0)",
        build: |v| Some(Resource::Session { id: text(v, 0)? }) },
    ResourceKind { name: "prompt", right: "prompt_right", covers: "session(#0), turn(#1)",
        build: |v| Some(Resource::Prompt { session: text(v, 0)?, turn: NodeId(u64::try_from(number(v, 1)?).ok()?) }) },
    ResourceKind { name: "project", right: "project_right", covers: "project(#0)",
        build: |v| Some(Resource::Project { id: text(v, 0)? }) },
    ResourceKind { name: "future sessions", right: "future_right", covers: "created($c), $c >= #0",
        build: |v| Some(Resource::FutureSessions { after_ms: number(v, 0)? }) },
    ResourceKind { name: "ssh", right: "ssh_right", covers: "ssh_host(#0)",
        build: |v| Some(Resource::Ssh { host: text(v, 0)? }) },
    ResourceKind { name: "surface", right: "surface_right", covers: "surface(#0)",
        build: |v| Some(Resource::Surface { uri: text(v, 0)? }) },
    ResourceKind { name: "sandbox", right: "sandbox_right", covers: "sandbox(#0)",
        build: |_| Some(Resource::Sandbox) },
    ResourceKind { name: "folder", right: "folder_right", covers: "folder(#0)",
        build: |v| Some(Resource::Folder { path: text(v, 0)? }) },
];

fn text(values: &[Term], i: usize) -> Option<String> { if let Some(Term::Str(s)) = values.get(i) { Some(s.clone()) } else { None } }

fn number(values: &[Term], i: usize) -> Option<i64> { if let Some(Term::Integer(n)) = values.get(i) { Some(*n) } else { None } }

impl ResourceKind {
    pub(crate) fn arity(&self) -> usize { self.covers.matches('#').count() }
    pub(crate) fn vars(&self) -> String { (0..self.arity()).map(|i| format!("$v{i}, ")).collect() }
    pub(crate) fn covers_with(&self, value: impl Fn(usize) -> String) -> String {
        (0..self.arity()).fold(self.covers.to_owned(), |body, i| body.replace(&format!("#{i}"), &value(i)))
    }
}

pub(crate) fn parts(resource: &Resource) -> (&'static ResourceKind, Vec<Term>) {
    match resource {
        Resource::Session { id } => (&KINDS[0], vec![string(id)]),
        Resource::Prompt { session, turn } => (&KINDS[1], vec![string(session), int(turn.0 as i64)]),
        Resource::Project { id } => (&KINDS[2], vec![string(id)]),
        Resource::FutureSessions { after_ms } => (&KINDS[3], vec![int(*after_ms)]),
        Resource::Ssh { host } => (&KINDS[4], vec![string(host)]),
        Resource::Surface { uri } => (&KINDS[5], vec![string(uri)]),
        Resource::Sandbox => (&KINDS[6], vec![string(SANDBOX)]),
        Resource::Folder { path } => (&KINDS[7], vec![string(path)]),
    }
}
