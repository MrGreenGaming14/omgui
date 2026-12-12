use std::borrow::Cow;
use std::sync::Arc;

use napi::bindgen_prelude::{Either, Null};
use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_app::Application;
use omgui_contracts_base::session::title;
use omgui_contracts_harness::Answer;
use omgui_core::{DecisionKind, DecisionStatus, Dom, ElementKind, Node, NodeId, answer as value, attr};
use omgui_session::decision::form::{FieldType, Form};
use omgui_session::decision::{APPROVALS, Choice, Decision, PLANS};
use serde::Serialize;
use serde_json::{Value, json};

struct Pending<'a> {
    node: &'a Node,
    decision: Decision,
}

impl<'a> Pending<'a> {
    fn read(dom: &Dom, node: &'a Node) -> Option<Self> {
        if !node.is_waiting_decision() {
            return None;
        }
        Some(Self { node, decision: Decision::from_node(dom, node)? })
    }

    /// A decision settled with a reason, shown disabled so its control doesn't outlive the harness
    /// that could answer it. Without a reason it is history, not a notice.
    fn settled(dom: &Dom, node: &'a Node) -> Option<Self> {
        if node.kind != ElementKind::Decision
            || node.str_attr(attr::STATUS).and_then(DecisionStatus::parse) != Some(DecisionStatus::Cancelled)
            || node.str_attr(attr::REASON).is_none_or(|reason| reason.trim().is_empty())
        {
            return None;
        }
        Some(Self { node, decision: Decision::from_node(dom, node)? })
    }

    fn is_editor(&self) -> bool {
        // OMP journals its free-text editor as a plan with an explicit empty option list.
        self.decision.kind == DecisionKind::Plan
            && self.decision.harness.as_deref() == Some("omp")
            && self.node.attr(attr::OPTIONS).is_some()
            && self.decision.options.is_empty()
    }

    fn choices(&self) -> impl Iterator<Item = Choice> + '_ {
        let d = &self.decision;
        let options = self.node.attr(attr::OPTIONS);
        let choices: &[Choice] = match d.kind {
            DecisionKind::Approval => &APPROVALS,
            DecisionKind::Plan if !self.is_editor() => &PLANS,
            _ => &[],
        };
        choices.iter().copied().filter(move |&(value, _, _)| {
            if options.is_none() {
                return value != value::ALLOW_SESSION;
            }
            d.options.iter().any(|option| {
                option == value
                    // OMP confirms use yes/no in the journal, but take a canonical approval reply.
                    || (d.kind == DecisionKind::Approval && d.harness.as_deref() == Some("omp")
                        && matches!((option.as_str(), value), ("yes", value::ALLOW_ONCE) | ("no", value::DENY)))
            })
        })
    }

    fn approval_body(&self, dom: &Dom) -> Cow<'_, str> {
        let mut body = Cow::Borrowed(self.decision.body.as_str());
        let mut append = |label: &str, detail: &str| {
            if !detail.trim().is_empty() && !body.contains(detail) {
                let text = body.to_mut();
                if !text.is_empty() {
                    text.push_str("\n\n");
                }
                text.push_str(label);
                text.push_str(detail);
            }
        };
        if let Some(tool) = self.decision.tool.as_deref() {
            append("Tool: ", tool);
        }
        if let Some(reason) = self.node.str_attr("x-claude-decision-reason") {
            append("Reason: ", reason);
        }
        if let Some(path) = self.node.str_attr("x-claude-blocked-path") {
            append("Blocked path: ", path);
        }
        if let Some(input) = self.node.str_attr("x-claude-decision-input") {
            append("Tool arguments:\n", input);
        } else {
            let call = self.node.int_attr(attr::CALL)
                .and_then(|id| dom.get(NodeId(id.try_into().ok()?)))
                .filter(|node| node.kind == ElementKind::Call)
                .or_else(|| dom.ancestors(self.node.id).find(|node| node.kind == ElementKind::Call));
            if let Some(call) = call {
                for input in dom.children_of_kind(call.id, ElementKind::Input) {
                    append("Tool arguments:\n", &input.text);
                }
            }
        }
        if let Some(rules) = self.node.str_attr("x-claude-session-permissions") {
            append("Allow for this session would grant:\n", rules);
        }
        body
    }

    fn project(self, dom: &Dom) -> Value {
        let d = &self.decision;
        let (kind, title) = match d.kind {
            DecisionKind::Approval => ("approval", d.tool.as_deref().unwrap_or("Approval required")),
            DecisionKind::Question => ("question", "Question"),
            DecisionKind::Plan if self.is_editor() => ("editor", "Edit text"),
            DecisionKind::Plan => ("plan", "Review plan"),
            DecisionKind::Form => ("form", "Form"),
        };
        let option = |value: &str, label: &str| json!({ "value": value, "label": label });
        let options: Vec<_> = if d.kind == DecisionKind::Question {
            d.options.iter().map(|o| option(o, o)).collect()
        } else {
            self.choices().map(|(v, label, _)| option(v, label)).collect()
        };
        let body = if d.kind == DecisionKind::Approval {
            self.approval_body(dom)
        } else {
            Cow::Borrowed(d.body.as_str())
        };
        json!({
            "id": d.id.to_string(),
            "kind": kind,
            "title": d.title.as_deref().unwrap_or(title),
            "body": body,
            "options": options,
            "multi": d.kind == DecisionKind::Question && d.multi,
            "fields": d.fields,
            "target": d.target,
            "sessionScope": d.session_scope,
            "status": if d.status == DecisionStatus::Waiting { "waiting" } else { "cancelled" },
            "reason": d.reason,
        })
    }

    fn validate(&self, mut values: Vec<String>, reason: String) -> Result<Answer> {
        let d = &self.decision;
        let reason = (!reason.trim().is_empty()).then_some(reason);
        match d.kind {
            DecisionKind::Approval => {
                if !matches!(values.as_slice(), [v] if self.choices().any(|c| c.0 == v.as_str())) {
                    return Err(invalid("Select one of the available approval options"));
                }
            }
            DecisionKind::Question => match values.as_slice() {
                [] => (), // Explicit skip.
                [v] if !v.trim().is_empty() || d.options.contains(v) => (), // Preset or free text.
                choices if d.multi && distinct(choices) && choices.iter().all(|v| d.options.contains(v)) => (),
                _ => return Err(invalid("Enter a single answer or select available question options")),
            },
            DecisionKind::Plan if self.is_editor() => {
                if values.len() > 1 {
                    return Err(invalid("Submit a single text value or cancel the editor"));
                }
            }
            DecisionKind::Plan => {
                if !matches!(values.as_slice(), [v] if self.choices().any(|c| c.0 == v.as_str())) {
                    return Err(invalid("Select one of the available plan options"));
                }
                if values[0] == value::EDIT && reason.is_none() {
                    return Err(invalid("Enter the edited plan before submitting it"));
                }
            }
            DecisionKind::Form => match values.as_mut_slice() {
                [] => {
                    // Codex elicitation expects an explicit decline; OMP cancels on no value.
                    if d.harness.as_deref() == Some("codex") {
                        values.push(value::DENY.into());
                    }
                }
                [submission] => *submission = validate_form(d.fields.as_deref(), submission)?,
                _ => return Err(invalid("Submit one JSON object for the form")),
            },
        }
        // Application supplies the local identity; the caller cannot impersonate an answerer.
        Ok(Answer { values, reason, ..Answer::default() })
    }
}

/// Waiting cards, plus the latest turn's settled ones: a card cancelled for a reason (its harness
/// stopped) stays visible but inactive, while older cancellations are history.
pub(super) fn pending(dom: &Dom) -> Vec<Value> {
    // A settled card only belongs to the turn that was open when its harness stopped; earlier
    // cancellations are history.
    let latest_turn = dom.root().and_then(|root| dom.children_of_kind(root.id, ElementKind::Turn).last().map(|turn| turn.id));
    dom.iter().filter_map(|node| {
        let card = Pending::read(dom, node)
            .or_else(|| latest_turn.filter(|turn| node.parent == *turn).and_then(|_| Pending::settled(dom, node)))?;
        Some(card.project(dom))
    }).collect()
}

#[derive(Serialize)]
struct DecisionNotice {
    session: String,
    id: String,
    title: String,
    body: String,
}

/// Native host only: project waiting cards of local live bindings, never history.
#[napi]
pub(crate) async fn pending_decision_notices(data_dir: String, ids: Either<Vec<String>, Null>) -> Result<String> {
    crate::runtime::with_loaded_app(data_dir, move |app| {
        let mut ids = match ids {
            Either::A(ids) => ids,
            Either::B(Null) => app.bindings(),
        };
        ids.sort_unstable();
        ids.dedup();
        let mut notices = Vec::new();
        for id in ids {
            let Some((binding, writer)) = app.binding_and_writer(&id) else { continue };
            let start = notices.len();
            writer.with_dom(|dom| project_notices(&id, dom, &mut notices));
            if notices.len() != start && !app.binding(&id).is_some_and(|current| Arc::ptr_eq(&current, &binding)) {
                // A retiring or replaced binding no longer owns an answerable card.
                notices.truncate(start);
            }
        }
        serde_json::to_string(&notices).map_err(|error| crate::operation_error("Serialize decision notices", error))
    }).await.map(|notices| notices.unwrap_or_else(|| "[]".into()))
}

fn project_notices(session: &str, dom: &Dom, notices: &mut Vec<DecisionNotice>) {
    let mut waiting = dom.iter().filter_map(|node| Pending::read(dom, node)).peekable();
    if waiting.peek().is_none() { return; }
    let name = title(dom);
    let name = name.as_deref().unwrap_or("A session");
    for Pending { decision, .. } in waiting {
        let action = match decision.kind {
            DecisionKind::Approval => "needs approval",
            DecisionKind::Question => "has a question",
            DecisionKind::Plan => "has a plan to review",
            DecisionKind::Form => "needs a form filled in",
        };
        notices.push(DecisionNotice {
            session: session.to_owned(),
            id: decision.id.to_string(),
            title: format!("{name} {action}"),
            body: decision.summary(),
        });
    }
}

pub(super) fn validate_in(dom: &Dom, decision: &str, values: Vec<String>, reason: String) -> Result<(NodeId, Answer)> {
    let id = decision_id(decision)?;
    let reply = dom.get(id).and_then(|node| Pending::read(dom, node))
        .ok_or_else(|| Error::from_reason("The decision is no longer waiting"))?
        .validate(values, reason)?;
    Ok((id, reply))
}

pub(super) async fn answer(app: &Application, session: &str, decision: &str, values: Vec<String>, reason: String) -> Result<()> {
    let live = app.library().live(session).ok_or_else(|| Error::from_reason("The selected session is not open"))?;
    let (id, reply) = live.writer.with_dom(|dom| validate_in(dom, decision, values, reason))?;
    app.answer(session, id, reply).await.map_err(|err| Error::from_reason(format!("Answer decision: {err}")))
}

fn invalid(message: impl Into<String>) -> Error {
    let message: String = message.into();
    Error::new(Status::InvalidArg, message)
}

fn decision_id(text: &str) -> Result<NodeId> {
    if text.len() <= 20 && text.bytes().all(|b| b.is_ascii_digit()) && !(text.len() > 1 && text.starts_with('0')) {
        if let Ok(id) = text.parse() {
            return Ok(NodeId(id));
        }
    }
    Err(invalid("Decision ID must be an unsigned decimal 64-bit integer"))
}

fn distinct<T: PartialEq>(items: &[T]) -> bool {
    items.iter().enumerate().all(|(i, item)| !items[..i].contains(item))
}

fn validate_form(schema: Option<&str>, submission: &str) -> Result<String> {
    let schema = schema.ok_or_else(|| invalid("The form has no declared fields"))?;
    let form = Form::parse(schema).map_err(invalid)?;
    let Ok(Value::Object(object)) = serde_json::from_str::<Value>(submission) else {
        return Err(invalid("The form answer must be a JSON object"));
    };
    let mut known = 0;
    for field in &form.fields {
        let Some(input) = object.get(&field.name) else {
            if field.required {
                return Err(invalid(format!("Form field '{}' is required", field.name)));
            }
            continue;
        };
        known += 1;
        let valid = match &field.ty {
            FieldType::String => input.as_str().is_some_and(|s| !field.required || !s.trim().is_empty()),
            FieldType::Boolean => input.is_boolean(),
            FieldType::Number => input.is_number(),
            FieldType::Integer => input.is_i64() || input.is_u64(),
            FieldType::Enum { values, .. } => values.contains(input),
            FieldType::Multi { values, .. } => input.as_array().is_some_and(|picked| {
                (!field.required || !picked.is_empty()) && distinct(picked) && picked.iter().all(|v| values.contains(v))
            }),
        };
        if !valid {
            return Err(invalid(format!("Invalid value for form field '{}'", field.name)));
        }
    }
    if known != object.len() {
        return Err(invalid("The form answer contains an undeclared field"));
    }
    // Forward only the parsed object we validated, not a possibly ambiguous encoding of it.
    Ok(Value::Object(object).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_core::Value as Attr;

    fn card(id: NodeId, kind: DecisionKind, attrs: &[(&str, Attr)]) -> Node {
        let mut node = Node {
            id, kind: ElementKind::Decision, parent: NodeId(1), children: Vec::new(),
            attrs: [(attr::STATUS.into(), "waiting".into()), (attr::KIND.into(), kind.into())].into(),
            text: "Prompt body".into(), created: 1,
        };
        node.attrs.extend(attrs.iter().map(|(name, v)| ((*name).into(), v.clone())));
        node
    }

    fn journal(harness: &str, nodes: Vec<Node>) -> Dom {
        let root = Node {
            id: NodeId(1), kind: ElementKind::Session, parent: NodeId::DOCUMENT,
            children: nodes.iter().filter(|node| node.parent == NodeId(1)).map(|node| node.id).collect(),
            attrs: [(attr::HARNESS.into(), harness.into())].into(), text: String::new(), created: 0,
        };
        let next = NodeId(nodes.iter().map(|node| node.id.0).max().unwrap_or(1) + 1);
        Dom::from_parts(std::iter::once(root).chain(nodes), next, 1).unwrap()
    }

    fn reply(dom: &Dom, id: u64, values: &[&str], reason: &str) -> Result<Answer> {
        let pending = Pending::read(dom, dom.get(NodeId(id)).unwrap()).unwrap();
        pending.validate(values.iter().map(|v| (*v).into()).collect(), reason.into())
    }

    #[test]
    fn pending_decision_notices_use_the_untitled_fallback_and_skip_cancelled_cards() {
        let dom = journal("omp", vec![
            card(NodeId(2), DecisionKind::Approval, &[]),
            card(NodeId(3), DecisionKind::Plan, &[]),
            card(NodeId(4), DecisionKind::Form, &[]),
            card(NodeId(5), DecisionKind::Question, &[
                (attr::STATUS, DecisionStatus::Cancelled.into()), (attr::REASON, "The harness stopped".into()),
            ]),
        ]);
        let mut notices = Vec::new();
        project_notices("untitled", &dom, &mut notices);
        notices.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        assert_eq!(notices.into_iter().map(|notice| notice.title).collect::<Vec<_>>(), [
            "A session needs approval", "A session has a plan to review", "A session needs a form filled in",
        ]);
    }

    #[test]
    fn pending_decision_notices_are_scoped_to_selected_live_local_bindings() {
        use crate::runtime::test_host::{install_local, response, run_in_workspace};
        use omgui_contracts_harness::{Adapter, Prompt, SessionConfig};
        use omgui_harness::testing::ScriptedAdapter;

        let temp = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(run_in_workspace(temp.path(), async |dir| {
            let app = install_local(dir, &omgui_trust::NodeIdentity::generate().unwrap()).await;
            let adapter = Arc::new(ScriptedAdapter::new("codex").with_question());
            app.register_adapter(adapter.clone(), &[]);
            let config = |id: &str| SessionConfig {
                session_id: id.into(), cwd: dir.into(), node: app.node().into(), ..SessionConfig::default()
            };
            let prompt = |text: &str| Prompt { text: text.into(), ..Prompt::default() };
            for (id, text) in [("first", "general"), ("other", "Other work")] {
                app.start("codex", config(id)).await.unwrap();
                app.send(id, prompt(text)).await.unwrap();
            }
            // An open journal (e.g. while preparing a launch) is not a live binding.
            let history = app.library().create("history").unwrap();
            let source = adapter.start(config("history"), history.writer).await.unwrap();
            source.send(prompt("An abandoned request")).await.unwrap();
            drop(source);

            let waiting_id = |id| {
                app.library().live(id).unwrap().writer.with_dom(|dom| {
                    dom.iter().find(|node| node.is_waiting_decision()).unwrap().id.to_string()
                })
            };
            let first_id = waiting_id("first");
            let first = json!({
                "session": "first", "id": first_id, "title": "general has a question",
                "body": "Color: Which color should I use?",
            });
            let other = json!({
                "session": "other", "id": waiting_id("other"), "title": "Other work has a question",
                "body": "Color: Which color should I use?",
            });
            let query = async |ids| response(pending_decision_notices(dir.into(), ids).await);
            assert_eq!(query(Either::B(Null)).await, json!([first, other]));
            assert_eq!(query(Either::A(Vec::new())).await, json!([]));
            app.library().close("history").unwrap();
            assert_eq!(query(Either::A(vec![
                "first".into(), "first".into(), "peer:elsewhere:first".into(), "history".into(),
            ])).await, json!([first]));
            assert!(app.library().live("history").is_none());

            answer(&app, "first", &first_id, vec!["Blue".into()], String::new()).await.unwrap();
            assert_eq!(query(Either::B(Null)).await, json!([other]));
        }));
        // Closing a binding aborts its observers. Join the runtime before deleting
        // the directory so their fixture handles are gone on Windows too.
        drop(runtime);
        temp.close().unwrap();
    }

    #[tokio::test]
    async fn pending_decision_notices_do_not_create_an_unopened_workspace() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().canonicalize().unwrap().join("not-loaded");
        let result = pending_decision_notices(missing.to_str().unwrap().into(), Either::B(Null)).await;
        assert_eq!(crate::runtime::test_host::response(result), json!([]));
        assert!(!missing.exists());
    }

    #[test]
    fn projects_only_waiting_cards_and_preserves_ids_above_js_integer_precision() {
        let big = NodeId(9_007_199_254_740_993);
        let dom = journal("acp", vec![
            card(big, DecisionKind::Approval, &[(attr::OPTIONS, Attr::List(vec![value::DENY.into()]))]),
            card(NodeId(2), DecisionKind::Approval, &[(attr::STATUS, "answered".into())]),
        ]);
        assert_eq!(pending(&dom), vec![json!({
            "id": "9007199254740993", "kind": "approval", "title": "Approval required", "body": "Prompt body",
            "options": [{ "value": "deny", "label": "Deny" }], "multi": false, "fields": null,
            "target": null, "sessionScope": null, "status": "waiting", "reason": null,
        })]);
        assert_eq!(decision_id("9007199254740993").unwrap(), big);
        assert_eq!(decision_id("18446744073709551615").unwrap(), NodeId(u64::MAX));
        for invalid in ["", "+2", "-1", "02", "2 ", "2.0", "2e0", "18446744073709551616"] {
            assert!(decision_id(invalid).is_err(), "accepted {invalid:?}");
        }
    }

    #[test]
    fn approval_description_preserves_arguments_from_the_linked_call() {
        let mut approval = card(NodeId(2), DecisionKind::Approval, &[
            (attr::CALL, NodeId(4).into()),
            ("x-claude-blocked-path", "/workspace/output".into()),
        ]);
        approval.parent = NodeId(3);
        approval.text = "Show the current branch".into();
        let turn = Node {
            id: NodeId(3), kind: ElementKind::Turn, parent: NodeId(1), children: vec![NodeId(2), NodeId(4)],
            attrs: [(attr::STATUS.into(), "waiting".into())].into(), text: String::new(), created: 1,
        };
        let call = Node {
            id: NodeId(4), kind: ElementKind::Call, parent: NodeId(3), children: vec![NodeId(5)],
            attrs: [(attr::TOOL.into(), "Bash".into())].into(), text: String::new(), created: 1,
        };
        let input = Node {
            id: NodeId(5), kind: ElementKind::Input, parent: NodeId(4), children: Vec::new(),
            attrs: Default::default(), text: r#"{"command":"git branch --show-current"}"#.into(), created: 1,
        };
        let dom = journal("claude-code", vec![approval, turn, call, input]);
        assert_eq!(pending(&dom)[0]["body"], concat!(
            "Show the current branch\n\nTool: Bash\n\nBlocked path: /workspace/output",
            "\n\nTool arguments:\n{\"command\":\"git branch --show-current\"}"
        ));
    }

    #[test]
    fn a_linked_file_call_names_the_target_and_an_exited_card_keeps_its_reason() {
        let mut approval = card(NodeId(2), DecisionKind::Approval, &[
            (attr::CALL, NodeId(4).into()),
            (attr::SESSION_SCOPE, "directory: /workspace/proj".into()),
        ]);
        approval.parent = NodeId(3);
        approval.text = "Allow tool: read\nPath: /workspace/proj".into();
        let turn = Node {
            id: NodeId(3), kind: ElementKind::Turn, parent: NodeId(1), children: vec![NodeId(2), NodeId(4)],
            attrs: [(attr::STATUS.into(), "waiting".into())].into(), text: String::new(), created: 1,
        };
        let call = Node {
            id: NodeId(4), kind: ElementKind::Call, parent: NodeId(3), children: vec![NodeId(5)],
            attrs: [(attr::TOOL.into(), "read".into())].into(), text: String::new(), created: 1,
        };
        let input = Node {
            id: NodeId(5), kind: ElementKind::Input, parent: NodeId(4), children: Vec::new(),
            attrs: Default::default(), text: r#"{"path":"/workspace/proj/src/main.rs:1"}"#.into(), created: 1,
        };
        let dom = journal("omp", vec![approval, turn, call, input]);
        let cards = pending(&dom);
        assert_eq!(cards[0]["target"], "/workspace/proj/src/main.rs:1", "the exact argument is shown verbatim");
        assert_eq!(cards[0]["body"], concat!(
            "Allow tool: read\nPath: /workspace/proj",
            "\n\nTool arguments:\n{\"path\":\"/workspace/proj/src/main.rs:1\"}"
        ), "the File row is separate from the grant scope and arguments");
        assert_eq!(cards[0]["sessionScope"], "directory: /workspace/proj");
        assert_eq!((cards[0]["status"].clone(), cards[0]["reason"].clone()), (json!("waiting"), Value::Null));

        let mut cancelled = card(NodeId(12), DecisionKind::Approval, &[
            (attr::CALL, NodeId(14).into()),
            (attr::STATUS, "cancelled".into()),
            (attr::REASON, "omp stopped before this was answered".into()),
        ]);
        cancelled.parent = NodeId(13);
        cancelled.text = "Allow tool: read\nPath: /workspace/proj".into();
        let mut earlier = card(NodeId(8), DecisionKind::Approval, &[
            (attr::STATUS, "cancelled".into()),
            (attr::REASON, "omp stopped before this was answered".into()),
        ]);
        earlier.parent = NodeId(3);
        let old_turn = Node {
            id: NodeId(3), kind: ElementKind::Turn, parent: NodeId(1), children: vec![NodeId(8)],
            attrs: [(attr::STATUS.into(), "cancelled".into())].into(), text: String::new(), created: 1,
        };
        let turn = Node {
            id: NodeId(13), kind: ElementKind::Turn, parent: NodeId(1), children: vec![NodeId(12), NodeId(14)],
            attrs: [(attr::STATUS.into(), "waiting".into())].into(), text: String::new(), created: 2,
        };
        let call = Node {
            id: NodeId(14), kind: ElementKind::Call, parent: NodeId(13), children: vec![NodeId(15)],
            attrs: [(attr::TOOL.into(), "read".into())].into(), text: String::new(), created: 2,
        };
        let input = Node {
            id: NodeId(15), kind: ElementKind::Input, parent: NodeId(14), children: Vec::new(),
            attrs: Default::default(), text: r#"{"path":"/workspace/proj/README.md"}"#.into(), created: 2,
        };
        let dom = journal("omp", vec![earlier, cancelled, old_turn, turn, call, input]);
        let cards = pending(&dom);
        assert_eq!(cards.len(), 1, "an earlier turn's cancellation is history");
        assert_eq!(cards[0]["status"], "cancelled");
        assert_eq!(cards[0]["reason"], "omp stopped before this was answered");
        assert_eq!(cards[0]["target"], "/workspace/proj/README.md");
        assert!(validate_in(&dom, "12", vec![value::ALLOW_ONCE.into()], String::new()).is_err(), "a settled card cannot be answered");
    }

    #[test]
    fn approval_does_not_fall_back_from_an_unoffered_scope() {
        let dom = journal("omp", vec![card(NodeId(2), DecisionKind::Approval, &[
            (attr::OPTIONS, Attr::List(vec!["yes".into(), "no".into()])),
        ])]);
        assert!(reply(&dom, 2, &[value::ALLOW_SESSION], "").is_err());
        assert!(reply(&dom, 2, &[value::DENY, value::ALLOW_ONCE], "").is_err());
        assert_eq!(reply(&dom, 2, &[value::ALLOW_ONCE], "").unwrap().values, [value::ALLOW_ONCE]);
    }

    #[test]
    fn questions_allow_free_text_but_multiple_answers_must_be_distinct_options() {
        let dom = journal("omp", vec![card(NodeId(2), DecisionKind::Question, &[
            (attr::MULTI, true.into()), (attr::OPTIONS, Attr::List(vec!["red".into(), "blue".into()])),
        ])]);
        assert_eq!(reply(&dom, 2, &["green"], "").unwrap().values, ["green"]);
        assert_eq!(reply(&dom, 2, &["red", "blue"], "").unwrap().values, ["red", "blue"]);
        assert!(reply(&dom, 2, &["red", "red"], "").is_err());
        assert!(reply(&dom, 2, &["red", "green"], "").is_err());
    }

    #[test]
    fn plan_verdict_is_distinct_from_omp_editor_text() {
        let dom = journal("omp", vec![
            card(NodeId(2), DecisionKind::Plan, &[]),
            card(NodeId(3), DecisionKind::Plan, &[(attr::OPTIONS, Vec::<String>::new().into())]),
        ]);
        let cards = pending(&dom);
        assert_eq!(cards[0]["kind"], "plan");
        assert_eq!(cards[1]["kind"], "editor");
        assert!(reply(&dom, 2, &[value::EDIT], " ").is_err());
        assert!(reply(&dom, 2, &["replacement plan"], "").is_err());
        assert_eq!(reply(&dom, 2, &[value::EDIT], "replacement plan\n").unwrap().reason.as_deref(), Some("replacement plan\n"));
        assert_eq!(reply(&dom, 3, &[""], "").unwrap().values, [""]);
    }

    #[test]
    fn form_rejects_missing_required_fields_and_unoffered_or_mistyped_values() {
        let schema = r#"{"type":"object","required":["count","confirm"],"properties":{
            "count":{"type":"integer"},"confirm":{"type":"boolean"},
            "choices":{"type":"array","items":{"enum":["yes","no"]}}
        }}"#;
        let dom = journal("codex", vec![card(NodeId(2), DecisionKind::Form, &[(attr::FIELDS, schema.into())])]);
        for invalid in [
            "[]", r#"{"count":1}"#, r#"{"count":"1","confirm":false}"#,
            r#"{"count":1,"confirm":false,"choices":["maybe"]}"#,
            r#"{"count":1,"confirm":false,"choices":["yes","yes"]}"#,
            r#"{"count":1,"confirm":false,"undeclared":true}"#,
        ] {
            assert!(reply(&dom, 2, &[invalid], "").is_err(), "accepted {invalid}");
        }
        let answer = reply(&dom, 2, &[r#"{"count":0,"confirm":false,"choices":["no"]}"#], "").unwrap();
        assert_eq!(serde_json::from_str::<Value>(&answer.values[0]).unwrap(), json!({"count": 0, "confirm": false, "choices": ["no"]}));
        assert_eq!(reply(&dom, 2, &[], "").unwrap().values, [value::DENY]);
    }
}
