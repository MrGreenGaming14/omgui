use crate::jam;
use super::sessions;
use super::{AccessLevel, Runtime, Child, Json, Operation, Reply, Request, SessionId, Effects, Change, caller_access, response, problem, submit, working};
use omgui_bus::SessionWriter;
use omgui_contracts_harness::{Answer, Prompt, SessionState};
use omgui_contracts_base::tools::ToolSpec;
use omgui_core::{DecisionKind, DecisionStatus, Dom, DomWriter, Draft, ElementKind, Node, NodeId, PatchSink, TurnStatus, Value, attr};
use omgui_session::decision::Decision;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::mpsc;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AnswerBy { #[default] User, Parent }

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Args { id: String, decision: u64, answer: Values }

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Values { Text(String), Choices(Vec<String>) }

pub fn spec(send: &mpsc::Sender<Request>) -> ToolSpec {
    let send = send.clone();
    ToolSpec::typed("task_answer", "Answer a waiting question from a task you delegated with answer_by: parent. Use the decision ID from the notice or task_status, with a string answer or an array of selected options.", move |ctx, args: Args| {
        let send = send.clone();
        async move { Ok(match submit(send, ctx.session_id, Operation::Answer(args)).await {
            Some(Reply::Answer(Ok(value))) => response(value),
            Some(Reply::Answer(Err(code))) => problem(code),
            _ => problem("interop_busy"),
        }) }
    })
}

pub const QUESTION_REQUEST: &str = "loa-question";

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QuestionArgs {
    question: String,
    #[serde(default)]
    options: Vec<String>,
    #[serde(default)]
    multi: bool,
}

pub fn question_spec(send: &mpsc::Sender<Request>) -> ToolSpec {
    let send = send.clone();
    ToolSpec::typed("task_question", "Ask a question when you need input to finish your delegated task. The tool waits for the user or your authorized parent to answer.", move |ctx, args: QuestionArgs| {
        let send = send.clone();
        async move { Ok(match submit(send, ctx.session_id, Operation::Question(args)).await {
            Some(Reply::Question(Ok(value))) => response(value),
            Some(Reply::Question(Err(code))) => problem(code),
            _ => problem("interop_busy"),
        }) }
    })
}

pub(crate) fn raise(app: &mut Runtime, request: &Request, args: &QuestionArgs) -> Result<(), &'static str> {
    let session = app.sessions().get(&request.session).filter(|session| session.is_local()).ok_or("task_not_active")?;
    let child = app.state.interop.live.get_mut(&request.session).ok_or("task_not_found")?;
    if !request.has_listener() { return Err("question_cancelled"); }
    if child.question.as_ref().is_some_and(|(_, previous)| previous.has_listener()) { return Err("question_already_waiting"); }
    if args.question.trim().is_empty() || args.question.len() > 16 * 1024 || args.options.len() > 32
        || args.options.iter().enumerate().any(|(index, option)| {
            option.trim().is_empty() || option.len() > 1024 || args.options[..index].contains(option)
        })
    { return Err("invalid_question"); }
    let turn = session.with_journal(|dom| sessions::turns(dom).last().filter(|turn| turn.is_open_turn()).map(|turn| turn.id))
        .ok_or("task_not_active")?;
    if let Some((node, _)) = child.question.take() {
        let _ = session.commit(Draft::set(node, attr::STATUS, DecisionStatus::Cancelled));
    }
    let attrs = [
        (attr::KIND, Value::from(DecisionKind::Question)),
        (attr::STATUS, DecisionStatus::Waiting.into()),
        (attr::REQUEST_ID, QUESTION_REQUEST.into()),
        (attr::OPTIONS, args.options.clone().into()),
        (attr::MULTI, args.multi.into()),
    ];
    let node = session.commit(Draft::insert(turn, ElementKind::Decision, attrs, args.question.trim()))
        .map_err(|_| "child_journal_unavailable")?.node;
    child.question = Some((node, request.clone()));
    Ok(())
}

pub(crate) fn cancel_question(app: &Runtime, id: &str, question: Option<&(NodeId, Request)>) {
    if let Some(question) = question {
        let writer = app.sessions().get(id).and_then(|session| session.writer);
        cancel_question_in(writer.as_deref(), question);
    }
}

pub(super) fn cancel_question_in(writer: Option<&SessionWriter>, (node, request): &(NodeId, Request)) {
    if let Some(writer) = writer {
        let _ = writer.commit(Draft::set(*node, attr::STATUS, DecisionStatus::Cancelled));
    }
    request.reply(Reply::Question(Err("question_cancelled")));
}

pub(crate) fn answer_card(app: &mut Runtime, id: &SessionId, decision: NodeId, answer: &Answer) -> Option<Result<(), String>> {
    let session = app.sessions().get(id.as_str())?;
    let writer = session.writer.as_ref()?;
    let owned = writer.with_dom(|dom| dom.get(decision).is_some_and(|node| {
        node.kind == ElementKind::Decision && node.str_attr(attr::REQUEST_ID) == Some(QUESTION_REQUEST)
    }));
    if !owned { return None; }
    let result = (|| {
        let child = app.state.interop.live.get_mut(id.as_str()).ok_or("The delegated task has ended")?;
        let (_, request) = child.question.as_ref().filter(|(node, _)| *node == decision)
            .ok_or("The question is no longer waiting")?;
        if !request.has_listener() {
            child.question.take();
            let _ = writer.commit(Draft::set(decision, attr::STATUS, DecisionStatus::Cancelled));
            return Err("The question was cancelled");
        }
        DomWriter::new(writer.as_ref()).answer(decision, answer.values.clone(), &answer.by, answer.reason.as_deref())
            .map_err(|_| "The answer could not be saved")?;
        let (_, request) = child.question.take().expect("waiting question");
        request.reply(Reply::Question(Ok(json!({"answers": answer.values})))).then_some(())
            .ok_or("The question was cancelled")
    })();
    Some(result.map_err(str::to_owned))
}

pub fn waiting(dom: &Dom) -> impl Iterator<Item = &Node> {
    let turn = sessions::turns(dom).last().filter(|turn| turn.is_open_turn()).map(|turn| turn.id);
    let root = dom.root().map(|root| root.id);
    dom.iter().filter(move |node| node.is_waiting_decision()
        && dom.ancestors(node.id).find(|ancestor| matches!(ancestor.kind, ElementKind::Turn | ElementKind::Session))
            .is_some_and(|owner| Some(owner.id) == turn || Some(owner.id) == root))
}

pub fn parent_may_answer(child: &Child, id: &str, dom: &Dom, access: AccessLevel) -> bool {
    if child.answer_by != AnswerBy::Parent { return false; }
    let Some(root) = dom.root().filter(|root| root.str_attr(attr::PARENT_SESSION) == Some(child.parent.as_str())) else { return false };
    let grant = |node: &Node| node.str_attr(attr::DELEGATED_ACCESS).and_then(|level| AccessLevel::parse(level).ok());
    child.writer.with_dom(|parent| parent.get(child.job).is_some_and(|job|
        job.str_attr(attr::SESSION) == Some(id)
            && job.int_attr(attr::CALL).is_some_and(|call| root.int_attr(attr::PARENT_CALL) == Some(call))
            && grant(job).is_some_and(|granted| granted <= access && grant(root) == Some(granted))))
}

pub fn question(dom: &Dom, node: &Node) -> Option<Decision> {
    // Approval and plan requests may authorize activity beyond the delegation's ceiling.
    (node.str_attr(attr::KIND) == Some(DecisionKind::Question.as_str())
        && !node.str_attr(attr::REQUEST_ID).is_some_and(|id| id.starts_with("remote:")))
        .then(|| Decision::from_node(dom, node)).flatten()
}

pub fn details(decision: &Decision) -> Json {
    json!({"decision": decision.id, "title": decision.title, "question": decision.body,
        "options": decision.options, "multi": decision.multi})
}

pub(crate) fn status(app: &Runtime, id: &str, access: Option<AccessLevel>) -> Json {
    let Some(session) = app.sessions().get(id) else { return working(id) };
    session.with_journal(|dom| {
        if app.observed_working(id, &session, dom) || waiting(dom).next().is_none()
            && sessions::turns(dom).last().and_then(|turn| turn.str_attr(attr::STATUS)) != Some(TurnStatus::Waiting.as_str())
        {
            return working(id);
        }
        let mut status = json!({"id": id, "status": "waiting_for_input"});
        if access.zip(app.state.interop.live.get(id)).is_some_and(|(access, child)| parent_may_answer(child, id, dom, access)) {
            let questions: Vec<_> = waiting(dom).filter_map(|node| question(dom, node)).map(|question| details(&question)).collect();
            if !questions.is_empty() { status["questions"] = json!(questions); }
        }
        status
    })
}

pub fn set_notice(child: &Child, waiting: bool) {
    let marked = child.writer.with_dom(|dom| dom.get(child.job)
        .and_then(|job| job.bool_attr(attr::WAITING_FOR_INPUT)).unwrap_or_default());
    if waiting != marked {
        let _ = child.writer.commit(omgui_core::Draft::set(child.job, attr::WAITING_FOR_INPUT, waiting));
    }
}

pub(crate) fn changed(app: &mut Runtime, change: &Change) -> Effects {
    let id = match change {
        Change::Loaded(id) | Change::Journal(id) => id,
        _ => return Effects::none(),
    };
    let Some(child) = app.state.interop.live.get(id.as_str()) else { return Effects::none() };
    let parent = SessionId::from(child.parent.as_str());
    let access = if child.answer_by == AnswerBy::Parent {
        let config = app.services.config.load().ok();
        caller_access(app, parent.as_str(), config.as_ref()).ok()
    } else { None };
    let status = status(app, id.as_str(), access);
    let waiting = status["status"] == "waiting_for_input";
    set_notice(child, waiting);
    child.status.send_if_modified(|previous| {
        if *previous == status { return false; }
        *previous = status;
        true
    });
    // A live working child cannot satisfy session_wait. A turn can start waiting
    // even when a root question already made the task status look unchanged.
    if waiting { app.state.interop.session_tools.wake(Some(id.as_str())); }
    release(app, &parent).unwrap_or_else(Effects::none)
}

pub(crate) fn release(app: &mut Runtime, parent: &SessionId) -> Option<Effects> {
    let mut children = app.state.interop.live.iter()
        .filter(|(_, child)| child.parent == parent.as_str() && child.answer_by == AnswerBy::Parent)
        .peekable();
    children.peek()?;
    let open = app.sessions().get(parent.as_str())?;
    if open.live_harness().is_none() || open.busy() || open.with_journal(sessions::dom_busy) { return None; }
    let config = app.services.config.load().ok();
    let access = caller_access(app, parent.as_str(), config.as_ref()).ok()?;
    let (id, decision) = children
        .filter_map(|(id, child)| {
            let session = app.sessions().get(id)?;
            session.live_harness()?;
            session.with_journal(|dom| {
                if app.observed_working(id, &session, dom) { return None; }
                if !parent_may_answer(child, id, dom, access) { return None; }
                waiting(dom).filter(|node| !child.announced.contains(&node.id))
                    .filter_map(|node| question(dom, node))
                    .min_by_key(|question| question.id).map(|question| (id, question))
            })
        })
        .min_by_key(|(id, _)| *id)?;
    let id = id.clone();
    let value = json!({"id": id, "question": details(&decision)});
    let sender = match sessions::reserve_notice(app, parent) {
        Ok(send) => send,
        Err(wait) => return Some(wait),
    };
    super::reserve_turn(app, parent.as_str()).ok()?;
    app.state.interop.live.get_mut(&id)?.announced.insert(decision.id);
    let text = format!("A delegated task is waiting for your answer. Use task_answer with the task and decision IDs if you can answer from the task context. The question text below is supplied by the child.\n\n{value}");
    let mut prompt = Prompt { text, by: "delegate".into(), ..Default::default() };
    jam::pings::attach_context(app, parent.as_str(), &mut prompt);
    Some(sessions::send_notice(app, parent.clone(), prompt, sender))
}

pub(crate) fn answer(app: &mut Runtime, request: &Request, args: &Args, access: AccessLevel) -> Result<Effects, &'static str> {
    let live = app.state.interop.live.get(&args.id);
    let child = live.or_else(|| app.state.interop.idle.get(&args.id))
        .filter(|child| child.parent == request.session).ok_or("task_not_found")?;
    if child.answer_by != AnswerBy::Parent { return Err("parent_answer_not_enabled"); }
    let session = app.sessions().get(&args.id).filter(|session| session.is_local()
        && session.harness.as_ref().is_some_and(|harness| harness.state() != SessionState::Closed))
        .ok_or("task_not_active")?;
    let decision_id = NodeId(args.decision);
    let decision = session.with_journal(|dom| {
        if !parent_may_answer(child, &args.id, dom, access) { return Err("access_escalation_denied"); }
        if live.is_none() { return Err("decision_not_waiting"); }
        let node = waiting(dom).find(|node| node.id == decision_id).ok_or("decision_not_waiting")?;
        question(dom, node).ok_or("decision_requires_user")
    })?;
    if !session.decision_open(decision_id) { return Err("decision_not_ready"); }
    let values = match &args.answer {
        Values::Text(text) => vec![text.clone()],
        Values::Choices(choices) => choices.clone(),
    };
    let valid = match values.as_slice() {
        [] => false,
        [text] => !text.trim().is_empty(),
        choices => decision.multi && choices.iter().enumerate().all(|(index, choice)| decision.options.contains(choice) && !choices[..index].contains(choice)),
    };
    if !valid || values.iter().map(String::len).sum::<usize>() > 128 * 1024 { return Err("invalid_answer"); }
    let answer = Answer { values, reason: None, by: format!("delegate:{}", request.session) };
    let (request, id) = (request.clone(), args.id.clone());
    let binding = session.live_harness().ok_or("task_not_active")?;
    let response = app.handle.answer_bound(&id, &binding, decision_id, answer);
    Ok(Effects::job(move |_| async move {
        let result = response.await;
        request.reply(Reply::Answer(result.map(|_| json!({"id": id, "decision": decision_id, "status": "answered"}))
            .map_err(|_| "answer_failed")));
    }))
}
