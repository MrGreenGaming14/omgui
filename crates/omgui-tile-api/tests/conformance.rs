//! Golden fixtures: `tests/fixtures/v<api>/<case>/{tile.rhai, cases.json}`.
//!
//! `cases.json`: `{ "api"?, "capabilities"?, "ctx"?, "compile_error"?, "steps": [..] }`.
//! A step is one of `{"init": {params, saved}}`, `{"view": {}}`,
//! `{"event": {kind, id, value}}`, `{"subscriptions": {}}`, each with either
//! `"expect"` (state / node / {state, effects} / subs) or `"error"` (substring).
//! The current state threads through init and event steps; a step may set
//! `"state"` to override it.

use std::collections::BTreeSet;
use std::path::Path;

use omgui_tile_api::{Capability, Ctx, Event, Tile};
use serde_json::{json, Value};

#[test]
fn fixtures() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let dirs = |dir: &Path| std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect::<Vec<_>>();
    let cases: Vec<_> = dirs(&root).iter().flat_map(|v| dirs(v)).collect();
    assert!(!cases.is_empty(), "no fixtures found");
    let failures: Vec<String> =
        cases.iter().filter_map(|dir| run(dir).err().map(|e| format!("{}: {e}", dir.display()))).collect();
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

fn run(dir: &Path) -> Result<(), String> {
    let source = std::fs::read_to_string(dir.join("tile.rhai")).map_err(|e| e.to_string())?;
    let spec: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("cases.json")).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let api = spec["api"].as_u64().unwrap_or(1) as u32;
    let caps: BTreeSet<Capability> = serde_json::from_value(spec.get("capabilities").cloned().unwrap_or(json!([])))
        .map_err(|e| e.to_string())?;
    let ctx: Ctx = serde_json::from_value(spec.get("ctx").cloned().unwrap_or(json!(Ctx::default())))
        .map_err(|e| e.to_string())?;
    let tile = match (Tile::compile(api, &source, &caps), spec["compile_error"].as_str()) {
        (Err(e), Some(want)) if e.contains(want) => return Ok(()),
        (Err(e), _) => return Err(format!("compile: {e}")),
        (Ok(_), Some(want)) => return Err(format!("compile: expected error {want:?}")),
        (Ok(tile), None) => tile,
    };
    let mut state = Value::Null;
    for (i, step) in spec["steps"].as_array().ok_or("steps must be an array")?.iter().enumerate() {
        if let Some(s) = step.get("state") {
            state = s.clone();
        }
        let result: Result<Value, String> = if let Some(init) = step.get("init") {
            let saved = init.get("saved").filter(|s| !s.is_null());
            tile.init(init.get("params").unwrap_or(&json!({})), saved).inspect(|s| state = s.clone())
        } else if step.get("view").is_some() {
            tile.view(&state, &ctx).map(|n| serde_json::to_value(n).unwrap())
        } else if let Some(event) = step.get("event") {
            let event: Event = serde_json::from_value(event.clone()).map_err(|e| format!("step {i}: {e}"))?;
            tile.update(&state, &event, &ctx).map(|u| {
                state = u.state.clone();
                json!({ "state": u.state, "effects": u.effects })
            })
        } else if step.get("subscriptions").is_some() {
            tile.subscriptions(&state, &ctx).map(|s| json!(s))
        } else {
            return Err(format!("step {i}: unknown step"));
        };
        match (result, step.get("expect"), step["error"].as_str()) {
            (Ok(got), Some(want), None) if got == *want => {}
            (Ok(got), Some(want), None) => return Err(format!("step {i}: expected {want}\n got {got}")),
            (Err(e), None, Some(want)) if e.contains(want) => {}
            (Err(e), None, Some(want)) => return Err(format!("step {i}: expected error {want:?}, got {e:?}")),
            (Ok(got), None, Some(want)) => return Err(format!("step {i}: expected error {want:?}, got {got}")),
            (Err(e), ..) => return Err(format!("step {i}: {e}")),
            (Ok(_), ..) => return Err(format!("step {i}: needs exactly one of expect/error")),
        }
    }
    Ok(())
}
