use std::collections::BTreeSet;
use std::io::{self, Write};
use std::sync::LazyLock;

use napi::{Error, Result, Status};
use omgui_contracts_harness::SessionState;
use omgui_core::{Dom, ElementKind, Role, attr};
use omgui_tile_api::{Capability, Ctx, Effect, Event, Node, Sub, Tile};
use omgui_util::{error::Errc, text::clip};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{operation_error, runtime::{Lease, blocking}, user_tile_store as store, validate_session_id};

const API: u32 = 1;
const MAX_EVENT_BYTES: usize = 16 << 10;
const MAX_VIEW_BYTES: usize = 1 << 20;
const MAX_INSPECTED_NODES: usize = 4096;
const MAX_MESSAGES: usize = 32;
const MAX_MESSAGE_BYTES: usize = 2048;

static PROCESS: LazyLock<String> = LazyLock::new(|| omgui_util::text::unique("tile"));

pub(crate) async fn list(data_dir: String, known: Option<String>) -> Result<Option<String>> {
    Lease::acquire(data_dir).await?.user_tiles(move |lease, catalog| {
        catalog.read(lease.data_dir(), known.as_deref()).map_err(|error| operation_error("List user tiles", error))
    }).await
}

pub(crate) async fn save(data_dir: String, input: String) -> Result<()> {
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        store::save(lease.data_dir(), &input, |source, session_read| {
            compile(source, session_read).map(drop).map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
        }).map_err(|error| operation_error("Save user tile", error))
    }).await
}

pub(crate) async fn review(data_dir: String, id: String) -> Result<String> {
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        store::grant_review(lease.data_dir(), &id).map_err(|error| operation_error("Review user tile grant", error))
    }).await
}

pub(crate) async fn grant(data_dir: String, id: String, allow: bool, reviewed: Option<String>) -> Result<()> {
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        store::set_grant(lease.data_dir(), &id, allow, reviewed.as_deref())
            .map_err(|error| operation_error("Change user tile grant", error))
    }).await
}

pub(crate) async fn preview(source: String, session_read: bool) -> Result<String> {
    store::validate_source(&source).map_err(|error| operation_error("Preview user tile", error))?;
    blocking(move || {
        let tile = compile(&source, session_read).map_err(|error| operation_error("Compile user tile preview", error))?;
        let initial = init(&tile, None)?;
        // The draft may declare access, but preview has no workspace, grants,
        // events, subscriptions or persistence.
        let node = tile.view(&initial, &Ctx::default()).map_err(|error| operation_error("Render user tile preview", error))?;
        serialize_view(&node)
    }).await
}

pub(crate) async fn run(data_dir: String, instance: String, session: Option<String>, event: Option<String>,
    expected: Option<String>) -> Result<String> {
    if let Some(session) = &session {
        validate_session_id(session)?;
    }
    let event = event.as_deref().map(parse_event).transpose()?;
    let lease = Lease::acquire(data_dir).await?;
    // A workspace transaction orders instance updates and keeps the grant/profile check current through rendering.
    lease.user_tiles(move |lease, _| run_locked(lease, &instance, session.as_deref(), event.as_ref(), expected.as_deref())).await
}

fn compile(source: &str, session_read: bool) -> std::result::Result<Tile, String> {
    let mut declared = BTreeSet::new();
    if session_read {
        declared.insert(Capability::SessionRead);
    }
    Tile::compile(API, source, &declared)
}

#[derive(Deserialize, Serialize)]
struct LocalState {
    revision: String,
    current: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resume: Option<Resume>,
}

#[derive(Deserialize, Serialize)]
struct Resume {
    process: String,
    value: Value,
}

fn run_locked(lease: &Lease, instance: &str, session: Option<&str>, event: Option<&Event>, expected: Option<&str>) -> Result<String> {
    let instance_key = store::parse_instance(instance).map_err(|error| operation_error("Open user tile instance", error))?;
    let loaded = store::load(lease.data_dir(), instance_key.id).map_err(|error| operation_error("Load user tile", error))?;
    if expected.is_some_and(|expected| expected != loaded.revision()) {
        return Err(Error::from_reason("The user tile definition changed. Waiting for the updated catalog."));
    }
    let def = &loaded.definition;
    let readable_session = session.filter(|_| def.session_read && def.granted);
    if event.is_some() && readable_session.is_some() {
        // Scope-rendered controls could echo selected-session data back into the local branch.
        return Err(Error::new(Status::InvalidArg, "User tiles with an approved selected session are read-only"));
    }
    let tile = compile(&def.source, def.session_read).map_err(|error| operation_error("Compile user tile", error))?;
    let stored = loaded.read_state(&instance_key).map_err(|error| operation_error("Read user tile state", error))?;
    let saved = (!stored.is_null()).then(|| serde_json::from_value::<LocalState>(stored))
        .transpose().map_err(|error| operation_error("Decode user tile state", error))?;
    let mut dirty = false;
    let mut local = match saved {
        Some(mut saved) if saved.revision == loaded.revision() => {
            if let Some(resume) = &mut saved.resume && resume.process != *PROCESS {
                saved.current = init(&tile, Some(&resume.value))?;
                resume.process.clone_from(&PROCESS);
                dirty = true;
            }
            saved
        }
        previous => {
            dirty = true;
            // A new script receives only the instance's explicitly persisted
            // local state through init, never the old transient view state.
            let mut resume = previous.and_then(|saved| saved.resume);
            let current = init(&tile, resume.as_ref().map(|resume| &resume.value))?;
            if let Some(resume) = &mut resume {
                resume.process.clone_from(&PROCESS);
            }
            LocalState { revision: loaded.revision().to_owned(), current, resume }
        }
    };

    // Only the local branch can write state. It sees renderer-originated actions and no session context.
    let mut ctx = Ctx { instance: instance.to_owned(), ..Ctx::default() };
    if let Some(event) = event {
        let update = tile.update(&local.current, event, &ctx).map_err(|error| operation_error("Update user tile", error))?;
        for effect in update.effects {
            let Effect::Persist { value } = effect else {
                return Err(Error::from_reason("Only local state persistence is supported for user tile effects"));
            };
            local.resume = Some(Resume { process: PROCESS.clone(), value });
        }
        local.current = update.state;
        dirty = true;
    }

    // The subscribed branch is rebuilt from the selected session on each render. Its state and
    // effects are never persisted or passed back into the local branch, even if the script attempts to save them.
    let scoped = if let Some(session) = readable_session {
        subscribed_state(lease, &tile, &local.current, session, &mut ctx)?
    } else {
        None
    };
    let node = tile.view(scoped.as_ref().unwrap_or(&local.current), &ctx).map_err(|error| operation_error("Render user tile", error))?;
    let output = serialize_view(&node)?;
    if dirty {
        let record = serde_json::to_value(local).map_err(|error| operation_error("Encode user tile state", error))?;
        loaded.write_state(&instance_key, &record).map_err(|error| operation_error("Save user tile state", error))?;
    }
    Ok(output)
}

fn init(tile: &Tile, saved: Option<&Value>) -> Result<Value> {
    tile.init(&Value::Object(Default::default()), saved).map_err(|error| operation_error("Initialize user tile", error))
}

fn subscribed_state(lease: &Lease, tile: &Tile, local: &Value, session: &str, ctx: &mut Ctx) -> Result<Option<Value>> {
    // The selected ID is usable for subscription selection only after approval. View context is
    // populated below only for an actual subscription and a found session.
    let subscription_ctx = Ctx { session: Some(session.to_owned()), ..ctx.clone() };
    let subscriptions = tile.subscriptions(local, &subscription_ctx)
        .map_err(|error| operation_error("Subscribe user tile", error))?;
    if subscriptions.is_empty() {
        return Ok(None);
    }
    let snapshot = lease.with_history(|app| {
        let Some(app) = app else { return Ok(None); };
        let dom = match app.snapshot(session) {
            Ok(dom) => dom,
            Err(error) if error.code == Errc::NotFound => return Ok(None),
            Err(error) => return Err(operation_error("Read selected session", error)),
        };
        let status = app.binding(session).map_or(SessionState::Closed, |binding| binding.state());
        let (busy, status) = match status {
            SessionState::Idle => (false, "idle"),
            SessionState::Running => (true, "running"),
            SessionState::Waiting => (true, "waiting"),
            SessionState::Closed => (false, "closed"),
        };
        Ok(Some((busy, json!({"session": session, "busy": busy, "status": status, "messages": messages(&dom)}))))
    })?;
    let Some((busy, value)) = snapshot else { return Ok(None); };
    ctx.session = subscription_ctx.session;
    ctx.busy = busy;
    let mut scoped = None;
    let mut input = Event { kind: "session".into(), id: String::new(), value };
    for subscription in subscriptions {
        let Sub::SessionEvents { id } = subscription else { continue; };
        input.id = id;
        let update = tile.update(scoped.as_ref().unwrap_or(local), &input, ctx)
            .map_err(|error| operation_error("Update user tile from selected session", error))?;
        scoped = Some(update.state);
    }
    Ok(scoped)
}

#[derive(Serialize)]
struct Message<'a> {
    role: &'a str,
    text: &'a str,
}

fn messages(dom: &Dom) -> Vec<Message<'_>> {
    let mut messages: Vec<_> = dom.root().into_iter().flat_map(|root| root.children.iter().rev())
        .filter_map(|id| dom.get(*id))
        .flat_map(|node| {
            // Text messages are children of the session or its turns, not of tools or decisions.
            let children = if node.kind == ElementKind::Turn { node.children.as_slice() } else { &[] };
            std::iter::once(node).chain(children.iter().rev().filter_map(|id| dom.get(*id)))
        })
        .take(MAX_INSPECTED_NODES)
        .filter_map(|node| {
            if node.kind != ElementKind::Message || node.is_thinking()
                || matches!(node.str_attr(attr::BY), Some("delegate" | "jam")) {
                return None;
            }
            let role @ (Role::User | Role::Assistant) = node.str_attr(attr::ROLE).and_then(Role::parse)? else { return None; };
            let text = clip(&node.text, MAX_MESSAGE_BYTES);
            (!text.trim().is_empty()).then(|| Message { role: role.as_str(), text })
        })
        .take(MAX_MESSAGES)
        .collect();
    messages.reverse();
    messages
}

fn parse_event(input: &str) -> Result<Event> {
    let invalid = || Error::new(Status::InvalidArg, "Invalid user tile event");
    if input.len() > MAX_EVENT_BYTES {
        return Err(invalid());
    }
    let mut fields: serde_json::Map<String, Value> = serde_json::from_str(input).map_err(|_| invalid())?;
    let (Some(Value::String(kind)), Some(Value::String(id)), Some(value)) =
        (fields.remove("kind"), fields.remove("id"), fields.remove("value"))
    else { return Err(invalid()); };
    let pair = |first, second| {
        value.as_object().is_some_and(|map| map.len() == 2
            && map.get(first).is_some_and(Value::is_string) && map.get(second).is_some_and(Value::is_boolean))
    };
    let valid = match kind.as_str() {
        "press" => value.is_null(),
        "toggle" => value.is_boolean(),
        "change" => value.is_string() || value.is_number(),
        "submit" | "select" => value.is_string(),
        "sort" => pair("column", "desc"),
        "expand" => pair("id", "open"),
        _ => false,
    };
    if valid && fields.is_empty() { Ok(Event { kind, id, value }) } else { Err(invalid()) }
}

fn serialize_view(node: &Node) -> Result<String> {
    let mut bytes = ViewBytes(Vec::new());
    serde_json::to_writer(&mut bytes, node).map_err(|error| operation_error("Serialize user tile view", error))?;
    String::from_utf8(bytes.0).map_err(|error| operation_error("Encode user tile view", error))
}

struct ViewBytes(Vec<u8>);

impl Write for ViewBytes {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > MAX_VIEW_BYTES - self.0.len() {
            return Err(io::Error::other("User tile view exceeds 1 MiB"));
        }
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_host::{install_local, response, with_workspace};
    use omgui_core::{DomWriter, NodeId, TurnStatus, Value as Attr};

    const INSTANCE: &str = "user:memo:00000000-0000-4000-8000-000000000001";
    const SOURCE: &str = r#"
        fn init(params, saved) { saved ?? "empty" }
        fn view(state, ctx) { ui.input("note", "Memo", #{ value: state }) }
        fn subscriptions(state, ctx) { [sub.session_events("chat")] }
        fn update(state, event, ctx) {
            if event.kind == "session" {
                let messages = event.value.messages;
                let summary = `${messages.len()}: ${messages[0].text}`;
                return #{ state: summary, effects: [fx.persist(summary)] };
            }
            if event.kind == "submit" {
                return #{ state: event.value, effects: [fx.persist(event.value)] };
            }
            event.value
        }
    "#;

    fn definition(source: &str) -> String {
        json!({"id": "memo", "title": "Memo", "source": source, "sessionRead": true}).to_string()
    }

    #[tokio::test]
    async fn edits_resume_only_explicitly_saved_state_and_reject_stale_views() {
        with_workspace(async |dir| {
            let preview = response(crate::user_tile_preview(SOURCE.into(), true).await);
            assert_eq!(preview["props"]["value"], "empty");
            let invalid = "fn init(params, saved) { 0 }";
            assert!(crate::user_tile_preview(invalid.into(), true).await.unwrap_err().reason.contains("missing fn view"));
            crate::save_user_tile(dir.into(), definition(SOURCE)).await.unwrap();
            let catalog: Value = serde_json::from_str(&crate::user_tiles(dir.into(), None).await.unwrap().unwrap()).unwrap();
            let known = catalog["revision"].as_str().unwrap();
            let revision = catalog["definitions"][0]["revision"].as_str().unwrap();
            assert!(crate::save_user_tile(dir.into(), definition(invalid)).await.unwrap_err().reason.contains("missing fn view"));
            assert!(crate::user_tiles(dir.into(), Some(known.into())).await.unwrap().is_none());

            let send = |kind: &str, value: &str| {
                let event = json!({"kind": kind, "id": "note", "value": value});
                crate::run_user_tile(dir.into(), INSTANCE.into(), None, Some(event.to_string()), Some(revision.into()))
            };
            response(send("submit", "saved").await);
            response(send("change", "draft").await);
            assert_eq!(send("session", "forged").await.unwrap_err().status, Status::InvalidArg);
            let current = response(crate::run_user_tile(dir.into(), INSTANCE.into(), None, None, None).await);
            assert_eq!(current["props"]["value"], "draft");
            let other = "user:memo:00000000-0000-4000-8000-000000000002";
            assert_eq!(response(crate::run_user_tile(dir.into(), other.into(), None, None, None).await), preview);

            crate::save_user_tile(dir.into(), definition(&SOURCE.replace("Memo", "Revised"))).await.unwrap();
            assert!(send("submit", "stale").await.unwrap_err().reason.contains("definition changed"));
            let refreshed = crate::user_tiles(dir.into(), Some(known.into())).await.unwrap().unwrap();
            let refreshed: Value = serde_json::from_str(&refreshed).unwrap();
            let next = refreshed["definitions"][0]["revision"].as_str().unwrap();
            assert_ne!(next, revision);
            let resumed = response(crate::run_user_tile(dir.into(), INSTANCE.into(), None, None, Some(next.into())).await);
            assert_eq!(resumed["props"]["label"], "Revised");
            assert_eq!(resumed["props"]["value"], "saved");
        }).await;
    }

    #[tokio::test]
    async fn only_a_reviewed_tile_can_read_visible_messages_and_session_effects_never_persist() {
        with_workspace(async |dir| {
            let app = install_local(dir, &omgui_trust::NodeIdentity::generate().unwrap()).await;
            let writer = app.library().create("chat").unwrap().writer;
            let w = DomWriter::new(&*writer).at(1);
            let root = w.insert(NodeId::DOCUMENT, ElementKind::Session, [
                (attr::ID, Attr::from("chat")), (attr::HARNESS, "omp".into()),
                (attr::NODE, app.node().into()), (attr::CREATED, 1i64.into()),
            ], "").unwrap();
            let turn = w.insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "").unwrap();
            w.insert(turn, ElementKind::Message, [(attr::ROLE, "assistant"), (attr::KIND, "thinking")], "hidden").unwrap();
            w.insert(turn, ElementKind::Message, [(attr::ROLE, "assistant")], "answer").unwrap();

            crate::save_user_tile(dir.into(), definition(SOURCE)).await.unwrap();
            let render = |event| crate::run_user_tile(dir.into(), INSTANCE.into(), Some("chat".into()), event, None);
            let grant = |reviewed| crate::grant_user_tile(dir.into(), "memo".into(), true, reviewed);
            let event = json!({"kind": "submit", "id": "note", "value": "private"}).to_string();
            assert_eq!(response(render(Some(event.clone())).await)["props"]["value"], "private");
            assert!(grant(None).await.unwrap_err().reason.contains("confirmation is required"));
            let review = crate::review_user_tile(dir.into(), "memo".into()).await.unwrap();
            grant(Some(review.clone())).await.unwrap();
            assert_eq!(response(render(None).await)["props"]["value"], "1: answer");
            assert!(render(Some(event)).await.unwrap_err().reason.contains("read-only"));
            crate::grant_user_tile(dir.into(), "memo".into(), false, None).await.unwrap();
            assert_eq!(response(render(None).await)["props"]["value"], "private");

            crate::save_user_tile(dir.into(), definition(&SOURCE.replace("Memo", "Changed"))).await.unwrap();
            assert!(grant(Some(review)).await.unwrap_err().reason.contains("changed after review"));
            assert_eq!(response(render(None).await)["props"]["value"], "private");
        }).await;
    }
}
