use std::path::Path;

use iced::keyboard::{Key, key::Named};
use iced_test::Simulator;
use omgui_tile_api::{Event, Node};
use serde_json::{Value, json};

use super::{Input, Local, apply, slider_step, view};

fn node(v: Value) -> Node { serde_json::from_value(v).expect("node") }

fn sim<'a>(node: &'a Node, local: &'a Local) -> Simulator<'a, Input> {
    Simulator::with_size(iced::Settings::default(), iced::Size::new(800.0, 900.0), view("t", node, local, Path::new("/profile")))
}

fn drain(ui: Simulator<'_, Input>) -> Vec<Input> { ui.into_messages().collect() }

fn events(inputs: Vec<Input>, local: &mut Local) -> Vec<Event> { inputs.into_iter().filter_map(|i| apply(local, i)).collect() }

fn ev(kind: &str, id: &str, value: Value) -> Event { Event { kind: kind.into(), id: id.into(), value } }

fn id(s: &str) -> iced::widget::Id { iced::widget::Id::from(s.to_owned()) }

#[test]
fn renders_texts_and_labels() {
    let n = node(json!({"type": "column", "children": [
        {"type": "text", "props": {"text": "Hello", "role": "title", "tone": "accent"}},
        {"type": "badge", "props": {"text": "3 new", "tone": "ok"}},
        {"type": "code", "props": {"text": "let x = 1;", "lang": "rust"}},
        {"type": "input", "id": "q", "props": {"label": "Query", "value": "abc"}},
        {"type": "slider", "id": "s", "props": {"label": "Volume", "value": 3, "min": 0, "max": 10}},
        {"type": "progress", "props": {"value": 0.5, "label": "Loading"}},
        {"type": "empty", "props": {"text": "Nothing here"}},
        {"type": "image", "props": {"path": "../secret.png"}},
    ]}));
    let mut local = Local::default();
    local.sync(&n);
    let mut ui = sim(&n, &local);
    for t in ["Hello", "3 new", "let x = 1;", "Query", "abc", "Volume", "3", "Loading", "Nothing here", "image path outside the profile: ../secret.png"] {
        assert!(ui.find(t).is_ok(), "{t}");
    }
}

#[test]
fn button_press_and_disabled() {
    let n = node(json!({"type": "row", "children": [
        {"type": "button", "id": "go", "props": {"label": "Go", "tone": "primary"}},
        {"type": "button", "id": "no", "props": {"label": "Nope", "disabled": true}},
    ]}));
    let mut local = Local::default();
    let mut ui = sim(&n, &local);
    ui.click("Go").unwrap();
    ui.click("Nope").unwrap();
    assert_eq!(events(drain(ui), &mut local), vec![ev("press", "go", Value::Null)]);
}

#[test]
fn pressable_card_presses_and_inner_button_wins() {
    let n = node(json!({"type": "column", "children": [
        {"type": "card", "id": "run", "props": {"label": "Run 1", "selected": true}, "children": [
            {"type": "text", "props": {"text": "Build #1"}},
            {"type": "button", "id": "open", "props": {"label": "Open"}},
        ]},
        {"type": "card", "props": {"surface": "well"}, "children": [{"type": "text", "props": {"text": "Static"}}]},
    ]}));
    let mut local = Local::default();
    let mut ui = sim(&n, &local);
    ui.click("Build #1").unwrap();
    ui.click("Open").unwrap();
    ui.click("Static").unwrap();
    assert_eq!(events(drain(ui), &mut local), vec![ev("press", "run", Value::Null), ev("press", "open", Value::Null)]);
}

#[test]
fn checkbox_toggle_and_section_emit_toggle() {
    let n = node(json!({"type": "column", "children": [
        {"type": "checkbox", "id": "c", "props": {"label": "Done", "checked": false}},
        {"type": "toggle", "id": "w", "props": {"label": "Wifi", "on": true}},
        {"type": "section", "id": "sec", "props": {"title": "More", "open": true}, "children": [{"type": "text", "props": {"text": "inside"}}]},
    ]}));
    let mut local = Local::default();
    local.sync(&n);
    let mut ui = sim(&n, &local);
    assert!(ui.find("inside").is_ok());
    ui.click(id("t/c")).unwrap();
    ui.click(id("t/w")).unwrap();
    ui.click("More").unwrap();
    assert_eq!(events(drain(ui), &mut local), vec![ev("toggle", "c", json!(true)), ev("toggle", "w", json!(false)), ev("toggle", "sec", json!(false))]);
}

#[test]
fn input_change_then_submit() {
    let n = node(json!({"type": "input", "id": "q", "props": {"label": "Query", "value": ""}}));
    let mut local = Local::default();
    local.sync(&n);
    let mut ui = sim(&n, &local);
    ui.click(id("t/q")).unwrap();
    ui.typewrite("h");
    assert_eq!(events(drain(ui), &mut local), vec![ev("change", "q", json!("h"))]);
    let mut ui = sim(&n, &local);
    ui.click(id("t/q")).unwrap();
    ui.typewrite("i");
    ui.tap_key(Key::Named(Named::Enter));
    assert_eq!(events(drain(ui), &mut local), vec![ev("change", "q", json!("hi")), ev("submit", "q", json!("h"))]);
    let mut ui = sim(&n, &local);
    ui.click(id("t/q")).unwrap();
    ui.tap_key(Key::Named(Named::Enter));
    assert_eq!(events(drain(ui), &mut local), vec![ev("submit", "q", json!("hi"))]);
}

#[test]
fn draft_survives_rerender_and_resets_on_prop_change() {
    let n = node(json!({"type": "input", "id": "q", "props": {"label": "Query", "value": "old"}}));
    let mut local = Local::default();
    local.sync(&n);
    apply(&mut local, Input::Draft { id: "q".into(), value: "typed".into() });
    local.sync(&n);
    assert!(sim(&n, &local).find("typed").is_ok());
    let changed = node(json!({"type": "input", "id": "q", "props": {"label": "Query", "value": "new"}}));
    local.sync(&changed);
    let mut ui = sim(&changed, &local);
    assert!(ui.find("new").is_ok());
    assert!(ui.find("typed").is_err());
}

#[test]
fn number_parses_and_rejects() {
    let n = node(json!({"type": "number", "id": "n", "props": {"label": "Count", "value": 2, "min": 0, "max": 10}}));
    let mut local = Local::default();
    local.sync(&n);
    let draft = |v: &str| Input::Draft { id: "n".into(), value: v.into() };
    assert_eq!(apply(&mut local, draft("7")), Some(ev("change", "n", json!(7))));
    assert_eq!(apply(&mut local, draft("2.5")), Some(ev("change", "n", json!(2.5))));
    assert_eq!(apply(&mut local, draft("11")), None);
    assert_eq!(apply(&mut local, draft("x")), None);
    local.sync(&n);
    assert!(sim(&n, &local).find("x").is_ok(), "invalid draft stays visible");
}

#[test]
fn textarea_edits_emit_change() {
    let n = node(json!({"type": "textarea", "id": "notes", "props": {"label": "Notes", "value": "ab"}}));
    let mut local = Local::default();
    local.sync(&n);
    assert!(sim(&n, &local).find("Notes").is_ok());
    let action = iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Insert('c'));
    let out = apply(&mut local, Input::Edit { id: "notes".into(), action });
    assert_eq!(out.map(|e| (e.kind, e.value.as_str().map(|s| s.trim_end().to_owned()))), Some(("change".into(), Some("cab".into()))));
    local.sync(&n);
    let unchanged = local.editors["notes"].content.text();
    assert!(unchanged.starts_with("cab"), "edit kept across same-prop view: {unchanged:?}");
    local.sync(&node(json!({"type": "textarea", "id": "notes", "props": {"label": "Notes", "value": "zz"}})));
    assert!(local.editors["notes"].content.text().starts_with("zz"));
}

#[test]
fn radio_emits_select_and_select_shows_choice() {
    let n = node(json!({"type": "column", "children": [
        {"type": "radio", "id": "r", "props": {"label": "Size", "options": [{"value": "s", "label": "Small"}, {"value": "l", "label": "Large"}], "selected": "s"}},
        {"type": "select", "id": "p", "props": {"label": "Pick", "options": [{"value": "a", "label": "Apple"}, {"value": "b", "label": "Banana"}], "selected": "b", "placeholder": "Choose"}},
    ]}));
    let mut local = Local::default();
    let mut ui = sim(&n, &local);
    for t in ["Size", "Pick"] { assert!(ui.find(t).is_ok(), "{t}") }
    assert!(ui.find(id("t/p")).is_ok());
    ui.click(id("t/r/1")).unwrap();
    assert_eq!(events(drain(ui), &mut local), vec![ev("select", "r", json!("l"))]);
}

#[test]
fn table_sort_and_select() {
    let table = |sort: Value| node(json!({"type": "table", "id": "tb", "props": {
        "label": "Runs",
        "columns": [{"id": "name", "title": "Name", "sortable": true}, {"id": "n", "title": "Count"}],
        "rows": [{"id": "r1", "cells": ["alpha", 1]}, {"id": "r2", "cells": ["beta", 2.5]}],
        "sort": sort,
    }}));
    let mut local = Local::default();
    let n = table(json!({"column": "n", "desc": false}));
    let mut ui = sim(&n, &local);
    assert!(ui.find("2.5").is_ok());
    ui.click("Name").unwrap();
    ui.click("Count").unwrap();
    ui.click("beta").unwrap();
    assert_eq!(events(drain(ui), &mut local), vec![ev("sort", "tb", json!({"column": "name", "desc": false})), ev("select", "tb", json!("r2"))]);
    let n = table(json!({"column": "name", "desc": false}));
    let mut ui = sim(&n, &local);
    ui.click("Name").unwrap();
    assert_eq!(events(drain(ui), &mut local), vec![ev("sort", "tb", json!({"column": "name", "desc": true}))]);
}

#[test]
fn tree_expand_and_select() {
    let tree = |expanded: Value| node(json!({"type": "tree", "id": "tr", "props": {
        "label": "Files", "expanded": expanded,
        "nodes": [{"id": "a", "text": "Alpha", "children": [{"id": "a1", "text": "Leaf"}]}, {"id": "b", "text": "Beta"}],
    }}));
    let mut local = Local::default();
    let closed = tree(json!([]));
    let mut ui = sim(&closed, &local);
    assert!(ui.find("Leaf").is_err());
    ui.click(id("t/tr/a/expand")).unwrap();
    ui.click("Beta").unwrap();
    assert_eq!(events(drain(ui), &mut local), vec![ev("expand", "tr", json!({"id": "a", "open": true})), ev("select", "tr", json!("b"))]);
    let open = tree(json!(["a"]));
    let mut ui = sim(&open, &local);
    ui.click("Leaf").unwrap();
    ui.click(id("t/tr/a/expand")).unwrap();
    assert_eq!(events(drain(ui), &mut local), vec![ev("select", "tr", json!("a1")), ev("expand", "tr", json!({"id": "a", "open": false}))]);
}

#[test]
fn list_renders_only_visible_window() {
    let items: Vec<Value> = (0..1000).map(|i| json!({"id": format!("i{i}"), "text": format!("Item {i}")})).collect();
    let n = node(json!({"type": "list", "id": "l", "props": {"label": "Items", "items": items}}));
    let mut local = Local::default();
    local.sync(&n);
    let mut ui = sim(&n, &local);
    assert!(ui.find("Item 0").is_ok());
    assert!(ui.find("Item 999").is_err());
    ui.click("Item 1").unwrap();
    assert_eq!(events(drain(ui), &mut local), vec![ev("select", "l", json!("i1"))]);
    let h = super::row_height(false);
    assert_eq!(apply(&mut local, Input::Scroll { id: "l".into(), offset: 990.0 * h, height: 10.0 * h }), None);
    local.sync(&n);
    let mut ui = sim(&n, &local);
    assert!(ui.find("Item 999").is_ok());
    assert!(ui.find("Item 0").is_err());
}

#[test]
fn textarea_echoed_value_keeps_cursor() {
    let mut local = Local::default();
    local.sync(&node(json!({"type": "textarea", "id": "notes", "props": {"value": "ab"}})));
    let action = iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Insert('c'));
    let echoed = apply(&mut local, Input::Edit { id: "notes".into(), action }).expect("change").value;
    let before = local.editors["notes"].content.cursor().position;
    assert_ne!((before.line, before.column), (0, 0));
    local.sync(&node(json!({"type": "textarea", "id": "notes", "props": {"value": echoed}})));
    let after = local.editors["notes"].content.cursor().position;
    assert_eq!((after.line, after.column), (before.line, before.column), "cursor kept on echo");
    local.sync(&node(json!({"type": "textarea", "id": "notes", "props": {"value": echoed}})));
    assert_eq!(local.editors["notes"].content.cursor().position.column, before.column);
}

#[test]
fn slider_step_defaults_to_hundredth_of_range() {
    let p = |v: Value| v.as_object().cloned().unwrap();
    assert_eq!(slider_step(&p(json!({})), 0.0, 1.0), 0.01);
    assert_eq!(slider_step(&p(json!({"step": 0.25})), 0.0, 1.0), 0.25);
    assert_eq!(slider_step(&p(json!({})), 5.0, 5.0), 1.0);
    assert_eq!(slider_step(&p(json!({"step": 0})), 0.0, 200.0), 2.0);
}
