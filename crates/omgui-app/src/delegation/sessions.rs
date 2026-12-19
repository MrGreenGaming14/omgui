use std::{collections::HashMap, sync::Arc};

use omgui_bus::{SessionId, SessionWriter};
use omgui_harness_api::{DeliveryError, NoticeAdmission, NoticeSender, Prompt, SessionState};
use omgui_harness_runtime::HarnessSession;
use omgui_core_api::{Dom, ElementKind, JobStatus, Node, TurnStatus, attr};
use omgui_core_api::NodeId;
use omgui_util_api::error::Errc;

use crate::Application;
use super::{DelegatedSend, Effects, Runtime, Spawn, Starting, finish, jam};

#[derive(Clone, Copy)]
pub(crate) enum Change {
    Loaded,
    Closed,
    TurnStarted,
    TurnEnded { turn: NodeId, status: TurnStatus },
    DecisionWaiting(NodeId),
    DecisionAnswered,
}

pub(crate) struct Sessions<'a> {
    pub(super) handle: &'a Application,
    pub(super) sent: &'a HashMap<String, Option<NodeId>>,
}

pub(crate) struct Session {
    pub writer: Arc<SessionWriter>,
    pub harness: Option<Arc<dyn HarnessSession>>,
    pub sent: bool,
}

impl Sessions<'_> {
    pub fn writer(&self, id: &str) -> Option<Arc<SessionWriter>> { Some(self.handle.library().live(id)?.writer) }

    pub fn get(&self, id: &str) -> Option<Session> {
        Some(Session { writer: self.writer(id)?, harness: self.handle.binding(id), sent: self.sent.contains_key(id) })
    }

    pub fn open(&self) -> impl Iterator<Item = (String, Session)> + '_ {
        self.handle.bindings().into_iter().filter_map(|id| self.get(&id).map(|session| (id, session)))
    }
}

impl Session {
    pub fn is_delegated(&self) -> bool { self.with_journal(|dom| dom.root().is_some_and(|root| root.attr(attr::DELEGATED_ACCESS).is_some())) }
    pub fn live_harness(&self) -> Option<Arc<dyn HarnessSession>> { self.harness.clone().filter(|harness| harness.state() != SessionState::Closed) }
    pub fn with_journal<T>(&self, read: impl FnOnce(&Dom) -> T) -> T { self.writer.with_dom(read) }
    pub fn busy(&self) -> bool { self.sent || self.live_harness().is_some_and(|harness| harness.state() == SessionState::Running) }
    pub fn binding_send_block(&self) -> Option<&'static str> {
        self.with_journal(omgui_session::rewind::recovery_block).unwrap_or(Some("the rewind recovery record is invalid"))
    }
    pub fn decision_open(&self, decision: NodeId) -> bool {
        self.live_harness().is_some() && self.with_journal(|dom| dom.get(decision).is_some_and(Node::is_waiting_decision))
    }
}

pub fn turns(dom: &Dom) -> impl DoubleEndedIterator<Item = &Node> {
    dom.root().into_iter().flat_map(|root| root.children.iter()).filter_map(|&id| dom.get(id)).filter(|node| node.kind == ElementKind::Turn)
}

pub fn dom_busy(dom: &Dom) -> bool {
    dom.has_open_turn() || dom.has_running_shell()
}

pub fn new_session_id() -> String { omgui_id::unique("omgui") }

pub(super) fn spawn(app: &mut Runtime, mut spawn: Spawn, prompt: Prompt) -> Effects {
    let id = spawn.config.session_id.clone();
    let capabilities = spawn.adapter.capabilities();
    app.state.interop.starting = Some(Starting { id: id.clone(), cancelled: false });
    Effects::job(move |app| async move {
        let launch = if capabilities.mcp_servers { app.ensure_interop_host().await } else { Ok(()) };
        app.prepare_interop_config(&spawn.harness, &capabilities, &mut spawn.config, Some(spawn.parent.clone()));
        let running = match launch {
            Ok(()) => app.launch_with(&id, async {
                super::start_child(&app, spawn).await.map_err(|error| omgui_util_api::error::err(Errc::Internal, error))
            }).await,
            Err(error) => Err(error),
        };
        let cancelled = app.try_orchestration(|runtime| {
            let cancelled = runtime.state.interop.starting.take().expect("admitted launch").cancelled;
            if cancelled || running.is_err() { runtime.state.interop.forget(&id); }
            if let Some((owner, board_join)) = runtime.state.interop.live.get(&id).and_then(|child| child.extension.clone()) {
                let kind = omgui_ext_api::EventKind::LaunchSettled { started: running.is_ok() && !cancelled, by: owner.clone(), board_join };
                crate::extensions::owner_event(runtime, &owner, &id, kind);
            }
            if !cancelled && let Err(error) = &running {
                let effects = finish(runtime, &id, JobStatus::Error, error.to_string());
                runtime.launch(effects);
            }
            let effects = jam::runner::launch_settled(runtime, &SessionId::from(id.as_str()), running.is_ok() && !cancelled);
            runtime.launch(effects);
            cancelled
        }).unwrap_or(false);
        match running {
            Ok(_) if cancelled => { let _ = app.close(&id, false).await; }
            Ok(harness) => {
                app.observe_orchestration(&id);
                let delegated = app.begin_delegated_send(&id);
                dispatch(&app, id, prompt, Dispatch::Bound(harness), delegated).await;
            }
            Err(_) => { let _ = app.library().close(&id); }
        }
    })
}

pub fn open(app: &mut Runtime, id: SessionId) -> Effects {
    app.handle.orchestration_event(super::OrchestrationEvent::Detached(id.to_string()));
    Effects::none()
}

pub fn interrupt(app: &mut Runtime, id: &SessionId, harness: Arc<dyn HarnessSession>) -> Effects {
    let id = id.to_string();
    app.state.sent.remove(&id);
    Effects::job(move |app| async move {
        if let Err(error) = app.interrupt_bound(&id, &harness).await { app.orchestration_notice(error.to_string()); }
    })
}

pub fn interrupt_and_close(app: &mut Runtime, id: &str) -> Effects {
    if let Some(start) = app.state.interop.starting.as_mut().filter(|start| start.id == id) {
        start.cancelled = true;
        return finish(app, id, JobStatus::Cancelled, String::new());
    }
    if app.state.interop.launches.contains_key(id) {
        return finish(app, id, JobStatus::Cancelled, String::new());
    }
    let id = id.to_owned();
    Effects::job(move |app| async move {
        let result = match app.request_close(&id) {
            Ok(close) => close.finish(false, true).await,
            Err(error) => Err(error),
        };
        if let Err(error) = result { app.orchestration_notice(error.to_string()); }
    })
}

pub fn steerable(app: &Runtime, key: Option<&SessionId>) -> bool {
    key.and_then(|key| app.handle.binding(key.as_str())).and_then(|harness| app.handle.adapter(harness.harness()))
        .is_some_and(|adapter| adapter.capabilities().queue_mid_turn)
}

pub fn notice_blocked(app: &Runtime, id: &SessionId) -> bool {
    app.state.waiting_notice.contains(id.as_str()) || app.sessions().get(id.as_str()).is_none_or(|session|
        session.binding_send_block().is_some()
            || session.with_journal(|dom| dom.waiting_decisions().any(|node| omgui_session::plan::is_app_plan(dom, node.id))))
}

pub fn reserve_notice(app: &mut Runtime, id: &SessionId) -> Result<NoticeSender, Effects> {
    if notice_blocked(app, id) { return Err(Effects::none()); }
    let harness = app.handle.binding(id.as_str()).filter(|harness| harness.state() != SessionState::Closed).ok_or_else(Effects::none)?;
    match harness.reserve_notice() {
        NoticeAdmission::Ready(send) => Ok(send),
        NoticeAdmission::Wait(ready) => {
            let id = id.to_string();
            app.state.waiting_notice.insert(id.clone());
            Err(Effects::job(move |app| async move {
                ready.await;
                app.with_orchestration(|ctx| { ctx.state.waiting_notice.remove(&id); });
                app.release_orchestration(&id);
            }))
        }
    }
}

pub fn steer_notice(id: SessionId, prompt: Prompt, complete: impl FnOnce(&mut Runtime, &SessionId, bool) -> Effects + Send + 'static) -> Effects {
    Effects::job(move |app| async move {
        let rejected = match app.send_with_delivery(id.as_str(), prompt).await {
            Ok(()) => false,
            Err(error @ DeliveryError::Rejected(_)) => {
                tracing::warn!(session = id.as_str(), error = %error.into_error(), "could not steer Jam notice");
                true
            }
            Err(DeliveryError::Uncertain(error)) => {
                app.orchestration_notice(error.to_string());
                false
            }
        };
        app.with_orchestration(|runtime| {
            let effects = complete(runtime, &id, rejected);
            runtime.launch(effects);
        });
    })
}

pub fn mark_sent(app: &mut Runtime, id: &str) {
    let turn = app.sessions().writer(id).and_then(|writer| writer.with_dom(|dom| turns(dom).next_back().map(|turn| turn.id)));
    app.state.sent.insert(id.to_owned(), turn);
}

pub fn send_notice(app: &mut Runtime, id: SessionId, mut prompt: Prompt, sender: NoticeSender) -> Effects {
    mark_sent(app, id.as_str());
    if app.sessions().get(id.as_str()).is_some_and(|session| session.is_delegated()) {
        jam::pings::attach_context(app, id.as_str(), &mut prompt);
    } else {
        crate::extensions::prepare_send(app, &id, &mut prompt);
    }
    let delegated = super::begin_send(app, id.as_str());
    Effects::job(move |app| async move { dispatch(&app, id.to_string(), prompt, Dispatch::Notice(sender), delegated).await })
}

pub fn send(app: &mut Runtime, id: SessionId, prompt: Prompt, harness: Arc<dyn HarnessSession>) -> Effects {
    mark_sent(app, id.as_str());
    let delegated = super::begin_send(app, id.as_str());
    Effects::job(move |app| async move { dispatch(&app, id.to_string(), prompt, Dispatch::Bound(harness), delegated).await })
}

enum Dispatch {
    Bound(Arc<dyn HarnessSession>),
    Notice(NoticeSender),
}

async fn dispatch(app: &Application, id: String, prompt: Prompt, send: Dispatch, delegated: Option<DelegatedSend>) {
    let output = match send {
        Dispatch::Notice(send) => send(prompt).await,
        Dispatch::Bound(harness) => app.send_bound(&id, &harness, prompt, None).await,
    };
    if let Err(error) = output {
        app.with_orchestration(|runtime| { runtime.state.sent.remove(&id); });
        if delegated.as_ref().is_some_and(|send| app.opens_delegated_turn(send, &id)) {
            app.finish_delegation(&id, JobStatus::Error, error.to_string());
        } else { app.orchestration_notice(error.to_string()); }
        app.release_orchestration(&id);
    }
}
