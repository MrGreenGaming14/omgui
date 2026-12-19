

#[test]
fn accepts_uppercase_invocations_without_lowercasing_arguments() {
    let (graph, args) = invocation("  JAMMIN Deploy Path=\"Some File\"").unwrap();
    assert_eq!(graph, "Deploy");
    assert_eq!(invocation("/jammin Deploy").unwrap().0, "Deploy");
    assert_eq!(args["Path"], "Some File");
    assert!(invocation("Please jammin").is_none());
}

use super::*;
use omgui_ext_api::{SessionEvent, ToolContext};
use std::{cell::RefCell, collections::VecDeque, path::{Path, PathBuf}};
use crate::{board::Boards, run::{Run, RunStore}};

mod jam_access;
mod jam_actions;
mod jam_board;
mod jam_programs;
mod jam_runner;
mod parity_access;
mod parity_board;
mod parity_programs;
mod parity_runner;
mod snapshots;

#[derive(Default)]
pub(super) struct TestHost {
    data: PathBuf,
    pub(super) cwd: PathBuf,
    sequence: usize,
    queue: VecDeque<Value>,
    launches: Vec<Value>,
    prompts: Vec<String>,
    closed: Vec<String>,
    cards: Vec<Value>,
    approvals: Vec<Value>,
    invocations: Vec<Value>,
    notices: Vec<omgui_ext_api::Message>,
    blocked: bool,
    native: bool,
    pub(super) overrides: Value,
    denied: bool,
    roles: Option<Vec<String>>,
}

fn test_agent(source: &str) -> RpcResult {
    let agent = omgui_settings_api::front_matter::split_front_matter(source).map_err(|e| e.to_string())?;
    let field = |name| agent.front.lines().filter_map(|line| line.split_once(':'))
        .find_map(|(key, value)| (key == name).then(|| value.trim().trim_matches(['"', '\''])));
    let model = field("model").and_then(|model| model.trim_matches(['[', ']']).split(',').next()).map(str::trim);
    Ok(json!({"body": agent.body, "model": model, "effort": field("thinkingLevel")}))
}

impl Host for TestHost {
    fn call(&mut self, call: HostCall) -> RpcResult {
        match call {
            HostCall::Mount {} => return Ok(json!({"root":self.data.join("extensions/jam"),"home":self.data,"global":self.data.join("jams")})),
            HostCall::Subscribe { .. } | HostCall::Changed { .. } | HostCall::Recover { .. } | HostCall::Policy { .. } | HostCall::Awaiting { .. } | HostCall::Notify { .. } => (),
            HostCall::Unique {} => { self.sequence += 1; return Ok(json!(format!("run-{}", self.sequence))); }
            HostCall::Ancestors { session } => return match session.as_str() {
                "unknown" => Err("parent_not_active".into()),
                "member" | "worker" => Ok(json!([session,"lead"])),
                _ if session.starts_with("worker-") => Ok(json!([session,"lead"])),
                _ => Ok(json!([session])),
            },
            HostCall::Agents { source: None, .. } => {
                let mut defaults = json!({});
                if let Ok(files) = std::fs::read_dir(self.cwd.join(".omp/agents")) {
                    for entry in files {
                        let path = entry.unwrap().path();
                        if path.extension().is_some_and(|ext| ext == "md") {
                            defaults[path.file_stem().unwrap().to_str().unwrap()] = test_agent(&std::fs::read_to_string(&path).unwrap())?;
                        }
                    }
                }
                return Ok(json!({"defaults":defaults,"roles":self.roles.as_deref().unwrap_or_default(),"complete":self.roles.is_some()}));
            }
            HostCall::Agents { source: Some(source), .. } => return test_agent(&source),
            HostCall::Context { .. } => return Ok(json!({"enabled":true,"limit":8,"cwd":self.cwd,"overrides":self.overrides})),
            HostCall::Admit { request, program, .. } => {
                self.queue.retain(|q| q["request"] != request);
                self.queue.push_back(json!({"request":request,"program":program}));
            }
            HostCall::Withdraw { request } => self.queue.retain(|q| q["request"] != request),
            HostCall::Spawn(spawn) => {
                if self.denied { return Err("access_escalation_denied".into()); }
                self.launches.push(spawn.args);
                return Ok(json!({"session":format!("worker-{}",self.launches.len())}));
            }
            HostCall::Native { operation, args, .. } => {
                if !self.native { return Err("native_worker_owner_unavailable".into()); }
                if operation == "start" { self.launches.push(args); }
                else if operation == "cancel" { self.closed.push(args["attempt"].as_str().unwrap().into()); }
            }
            HostCall::Interrupt { session, close: true } => self.closed.push(session),
            HostCall::Approval { action, .. } => {
                self.approvals.push(action);
                return Ok(json!({"review":format!("approval-{}",self.approvals.len())}));
            }
            HostCall::Exec { invocation, review, .. } => {
                assert_eq!(self.approvals.last(),Some(&invocation));
                self.invocations.push(invocation);
                return Ok(json!({"request":review}));
            }
            HostCall::Cancel { request } => self.closed.push(request),
            HostCall::Card { card, .. } => { self.cards.push(card); return Ok(json!(self.cards.len())); }
            HostCall::Notice(message) => {
                if self.blocked { return Ok(json!("blocked")); }
                self.notices.push(message);
                return Ok(json!("queued"));
            }
            HostCall::SaveSettings { settings } => self.prompts.push(settings.to_string()),
            HostCall::Answer { session, .. } => self.prompts.push(session),
            call => panic!("unexpected host call: {call:?}"),
        }
        Ok(Value::Null)
    }
}

pub(super) struct Fixture {
    jam: RefCell<Jam>,
    pub(super) host: RefCell<TestHost>,
}

impl Fixture {
    fn initialized(dir: &Path) -> Self {
        std::fs::create_dir_all(dir).unwrap();
        let app = Self { jam: RefCell::default(), host: RefCell::new(TestHost {
            data: dir.into(), cwd: dir.into(), overrides: json!({}), ..Default::default()
        }) };
        app.request(ExtensionCall::Initialize { protocol: PROTOCOL, manifest: Box::new(manifest()), grants: manifest().permissions, settings: json!({}) }).unwrap();
        app
    }

    fn mounted(dir: &Path) -> Self {
        let app = Self::initialized(dir);
        let services = runtime::Services::open(&mut *app.host.borrow_mut(), Default::default()).unwrap();
        app.jam.borrow_mut().active = Some((services, State::default()));
        app
    }

    pub(super) fn new(dir: &Path) -> Self {
        let app = Self::initialized(dir);
        app.request(ExtensionCall::Activate {}).unwrap();
        app
    }
    fn request(&self, call: ExtensionCall) -> RpcResult { self.jam.borrow_mut().dispatch(call, &mut *self.host.borrow_mut()) }
    pub(super) fn action(&self, session: &str, action: &str, mut payload: Value, gesture: bool) -> RpcResult {
        payload["session"] = json!(session);
        self.request(ExtensionCall::Action { tile: "jam".into(), action: action.into(), gesture, payload })
    }
    fn open(&self) -> String { self.action("lead", "open", json!({}), false).unwrap().as_str().unwrap().into() }
    fn tool(&self, session: &str, name: &str, args: Value) -> Result<String,String> {
        let ctx = ToolContext { session: session.into(), caller: None, parent: None };
        let reply = self.request(ExtensionCall::Tool(ToolCall { name: name.into(), args, ctx }))?;
        Ok(reply["content"][0]["text"].as_str().unwrap().into())
    }
    fn event(&self, session: &str, kind: EventKind) { self.request(ExtensionCall::Session(SessionEvent { session:session.into(), kind })).unwrap(); }
    fn hook(&self, event: &str, data: Value) -> RpcResult {
        self.request(ExtensionCall::Hook { session: "lead".into(), event: event.into(), data })
    }
    fn admit(&self, room: bool) -> Value {
        let mut queued = self.host.borrow_mut().queue.pop_front().expect("queued request");
        queued["room"] = json!(room);
        let result = self.hook("admit", queued.clone()).unwrap();
        if result == "retry" { self.host.borrow_mut().queue.push_back(queued); }
        result
    }
    pub(super) fn boards(&self) -> Boards { self.jam.borrow().active.as_ref().unwrap().0.boards.clone() }
    pub(super) fn runs(&self) -> RunStore { self.jam.borrow().active.as_ref().unwrap().0.run_store.clone() }
    fn latest(&self) -> Run {
        let board = self.boards().load("lead").unwrap();
        self.runs().load("lead", &board.runs.last().unwrap().id).unwrap()
    }
    fn graph(&self, source: &str) { self.tool("lead", "jam_graph_write", json!({"toml":source})).unwrap(); }
    fn snapshot(&self, id: &str, known: Option<&str>, detail: Option<&str>) -> Option<Value> {
        let value = self.action(id,"snapshot",json!({"known":known,"detail":detail}),false).unwrap();
        (!value.is_null()).then_some(value)
    }
    fn update(&self, id: &str, action: actions::JamAction) -> RpcResult {
        self.action(id, "action", json!({"action":action}), false)
    }
    fn done(&self, id: &str, outcome: &str) {
        self.tool(id,"jam_done",json!({"outcome":outcome,"summary":"finished"})).unwrap();
        self.event(id,EventKind::TurnEnded { turn: 1, status: "done".into() });
    }
}
