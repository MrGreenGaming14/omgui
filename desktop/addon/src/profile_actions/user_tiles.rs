use napi::Result;
use omgui_harness_api::SessionState;
use omgui_core_api::{Dom, ElementKind, Role, attr};
use omgui_util_api::text::clip;
use omgui_util_api::error::Errc;
use serde::Serialize;
use serde_json::{Value, json};

use crate::runtime::Lease;
use omgui_node_settings::user_tile_store as store;
use omgui_napi::{operation_error, validate_session_id};

const MAX_INSPECTED_NODES: usize = 4096;
const MAX_MESSAGES: usize = 32;
const MAX_MESSAGE_BYTES: usize = 2048;

pub(crate) async fn list(data_dir: String, known: Option<String>) -> Result<Option<String>> {
    Lease::acquire(data_dir).await?.user_tiles(move |lease, catalog| {
        catalog.read(lease.data_dir(), known.as_deref()).map_err(|error| operation_error("List user tiles", error))
    }).await
}

pub(crate) async fn save(data_dir: String, input: String) -> Result<()> {
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        store::save(lease.data_dir(), &input).map_err(|error| operation_error("Save user tile", error))
    }).await
}

pub(crate) async fn grant(data_dir: String, id: String, allow: bool, reviewed: Option<String>) -> Result<Option<String>> {
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        if allow && reviewed.is_none() {
            return store::grant_review(lease.data_dir(), &id).map(Some).map_err(|error| operation_error("Review user tile grant", error));
        }
        store::set_grant(lease.data_dir(), &id, allow, reviewed.as_deref())
            .map(|()| None).map_err(|error| operation_error("Change user tile grant", error))
    }).await
}

fn load<'a>(lease: &Lease, instance: &'a str, revision: &str) -> Result<(store::LoadedTile, store::Instance<'a>)> {
    let key = store::parse_instance(instance).map_err(|error| operation_error("Open user tile instance", error))?;
    let loaded = crate::extension_rpc::load(lease, key.id, revision)?;
    Ok((loaded, key))
}

pub(crate) async fn state(data_dir: String, instance: String, revision: String, session: Option<String>) -> Result<String> {
    if let Some(session) = &session {
        validate_session_id(session)?;
    }
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        let (loaded, key) = load(lease, &instance, &revision)?;
        let stored = loaded.read_state(&key).map_err(|error| operation_error("Read user tile state", error))?;
        let snapshot = match session {
            Some(id) if loaded.definition.session_read && loaded.definition.granted => snapshot(lease, &id)?,
            _ => None,
        };
        let mut state = json!({"saved": stored.pointer("/resume/value"), "snapshot": snapshot});
        if snapshot.is_none() {
            let events = crate::extension_rpc::events(lease, &loaded.definition)?;
            if !events.is_empty() { state["events"] = json!(events); }
        }
        Ok(state.to_string())
    }).await
}

pub(crate) async fn persist(data_dir: String, instance: String, revision: String, value: String) -> Result<()> {
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        let (loaded, key) = load(lease, &instance, &revision)?;
        let value: Value = serde_json::from_str(&value).map_err(|error| operation_error("Decode user tile state", error))?;
        loaded.write_state(&key, &json!({"resume": {"value": value}})).map_err(|error| operation_error("Save user tile state", error))
    }).await
}

fn snapshot(lease: &Lease, session: &str) -> Result<Option<Value>> {
    lease.with_history(|app| {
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
        Ok(Some(json!({"session": session, "busy": busy, "status": status, "messages": messages(&dom)})))
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_host::{install_local, response, with_workspace};
    use omgui_core_api::writer::DomWriter;
    use omgui_core_api::{TurnStatus, Value as Attr};

    const INSTANCE: &str = "user:memo:00000000-0000-4000-8000-000000000001";
    const SOURCE: &str = "function view() { return ui.text('Memo') }";

    fn definition(source: &str) -> String {
        json!({"id": "memo", "title": "Memo", "source": source, "sessionRead": true}).to_string()
    }

    #[tokio::test]
    async fn edits_preserve_persisted_state_and_reject_stale_writes() {
        with_workspace(async |dir| {
            crate::profile_actions::save_user_tile(dir.into(), definition(SOURCE)).await.unwrap();
            let catalog: Value = serde_json::from_str(&crate::profile_actions::user_tiles(dir.into(), None).await.unwrap().unwrap()).unwrap();
            let revision = catalog["definitions"][0]["revision"].as_str().unwrap();
            let save = |n: i32| crate::profile_actions::persist_user_tile(dir.into(), INSTANCE.into(), revision.into(), n.to_string());
            save(42).await.unwrap();
            let other = "user:memo:00000000-0000-4000-8000-000000000002";
            assert_eq!(response(crate::profile_actions::user_tile_state(dir.into(), other.into(), revision.into(), None).await)["saved"], Value::Null);
            crate::profile_actions::save_user_tile(dir.into(), definition(&SOURCE.replace("Memo", "Revised"))).await.unwrap();
            assert!(save(7).await.unwrap_err().reason.contains("definition changed"));
            let refreshed = crate::profile_actions::user_tiles(dir.into(), Some(catalog["revision"].as_str().unwrap().into())).await.unwrap().unwrap();
            let refreshed: Value = serde_json::from_str(&refreshed).unwrap();
            let next = refreshed["definitions"][0]["revision"].as_str().unwrap();
            assert_eq!(response(crate::profile_actions::user_tile_state(dir.into(), INSTANCE.into(), next.into(), None).await)["saved"], 42);
        }).await;
    }

    #[tokio::test]
    async fn only_a_reviewed_tile_can_read_visible_messages() {
        with_workspace(async |dir| {
            let app = install_local(dir, &omgui_trust::NodeIdentity::generate().unwrap()).await;
            let writer = app.library().create("chat").unwrap().writer;
            let w = DomWriter::new(&*writer).at(1);
            let root = w.insert(omgui_core_api::DOCUMENT, ElementKind::Session, [
                (attr::ID, Attr::from("chat")), (attr::HARNESS, "omp".into()),
                (attr::NODE, app.node().into()), (attr::CREATED, 1i64.into()),
            ], "").unwrap();
            let turn = w.insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "").unwrap();
            w.insert(turn, ElementKind::Message, [(attr::ROLE, "assistant"), (attr::KIND, "thinking")], "hidden").unwrap();
            w.insert(turn, ElementKind::Message, [(attr::ROLE, "assistant")], "answer").unwrap();

            crate::profile_actions::save_user_tile(dir.into(), definition(SOURCE)).await.unwrap();
            let catalog: Value = serde_json::from_str(&crate::profile_actions::user_tiles(dir.into(), None).await.unwrap().unwrap()).unwrap();
            let revision = catalog["definitions"][0]["revision"].as_str().unwrap();
            let read = || crate::profile_actions::user_tile_state(dir.into(), INSTANCE.into(), revision.into(), Some("chat".into()));
            let grant = |reviewed| crate::profile_actions::grant_user_tile(dir.into(), "memo".into(), true, reviewed);
            let review = grant(None).await.unwrap().unwrap();
            assert_eq!(response(read().await)["snapshot"], Value::Null);
            grant(Some(review.clone())).await.unwrap();
            assert_eq!(response(read().await)["snapshot"]["messages"], json!([{"role":"assistant", "text":"answer"}]));
            crate::profile_actions::grant_user_tile(dir.into(), "memo".into(), false, None).await.unwrap();
            assert_eq!(response(read().await)["snapshot"], Value::Null);
            crate::profile_actions::save_user_tile(dir.into(), definition(&SOURCE.replace("Memo", "Changed"))).await.unwrap();
            assert!(grant(Some(review)).await.unwrap_err().reason.contains("changed after review"));
        }).await;
    }
}
