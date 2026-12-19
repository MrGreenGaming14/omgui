use super::*;

#[test]
fn jam_snapshot_projects_the_local_human_board_and_archived_graphs() {
    use crate::{USER, board::AutoState, graph::{Roots, load_source}, run::{Action, Run}};

    let directory = tempfile::tempdir().unwrap();
    let app = Fixture::new(directory.path());
    let root = app.open();
    let boards = app.boards();
    let runs = app.runs();
    boards.join(&root, "member", "worker").unwrap();
    boards.status(&root, "member", "Reviewing the draft").unwrap();
    boards.set_presence(&root, "member", AutoState::Working);
    boards.channel(&root, "lead", "#private", &["member".into()]).unwrap();
    let private = boards.post(&root, "member", Some("#private"), "Private post", "Private body @user").unwrap();
    let private_reply = boards.reply(&root, "lead", &private, "Private reply").unwrap();
    boards.mark_read(&root, USER, &[private.clone(), private_reply.clone()]).unwrap();
    let public = boards.post(&root, "lead", None, "Public post", "Public body").unwrap();
    let own_reply = boards.reply(&root, USER, &public, "My reply").unwrap();
    let public_reply = boards.reply(&root, "member", &public, "Public reply @user").unwrap();
    let followup = boards.reply(&root, "lead", &public, "Follow-up").unwrap();
    boards.mark_read(&root, USER, std::slice::from_ref(&public)).unwrap();

    let global = directory.path().join("jams");
    std::fs::create_dir(&global).unwrap();
    std::fs::write(global.join("checks.toml"), r#"
[interface]
outcomes = ["clear"]

[[node]]
id = "inspect"
prompt = "Inspect the draft"
outcomes = ["ready"]

[[node]]
id = "report"
description = "Record the inspection result"
prompt = "Report your findings"
outcomes = ["clear"]

[[edge]]
from = "inspect"
on = "ready"
to = "report"
"#).unwrap();
    let loaded = load_source(r#"
args = { release = "required" }

[[node]]
id = "review"
agent = "reviewer"
description = "Check the draft before publishing"
prompt = "Review the draft"
outcomes = ["done", "check"]

[[node]]
id = "publish"
harness = "omp"
prompt = "Publish the draft"
after = ["review"]
outcomes = ["done"]

[[node]]
id = "checks"
graph = "checks"
description = "Run an inspection on request"

[[node]]
id = "collect"
prompt = "Collect the result"
for_each = "review.items"
outcomes = ["done"]

[[node]]
id = "baseline"
graph = "checks"

[[node]]
id = "scan"
description = "Scan the release"
run = ["printf", "%s", "{{args.release}}"]
outcomes = ["done"]

[[node]]
id = "announce"
after = ["scan"]
run = "printf '%s' \"$JAM_RUN\""
outcomes = ["done"]

[[edge]]
from = "review"
on = "check"
to = "checks"
max_visits = 2
"#, &Roots { global, agents: vec!["reviewer".into()], ..Roots::default() }, [("release".into(), "nightly preview".into())].into()).unwrap();
    let mut run = Run::new("release-run", loaded, 3);
    run.set_clock(1234);
    let exec = |action| match action { Action::Exec(exec) => Some(exec), _ => None };
    let scan = run.start().into_iter().find_map(exec).unwrap();
    let pending_scan = scan.resolve(directory.path());
    run.hold(&scan.path, &pending_scan);
    run.started("review", "member", None, None);
    runs.save(&root, &run).unwrap();
    boards.index_run(&root, &run.id, "Release review", run.status.as_str()).unwrap();
    runs.save_layout(&root, &run.id, r#"{"review":[17.5,-25],"checks/report":[100,200]}"#).unwrap();

    let loaded = load_source(r#"
[[node]]
id = "ship"
prompt = "Ship the draft"
outcomes = ["released"]

[[node]]
id = "notify"
description = "Notify release recipients"
for_each = "ship.items"
run = ["printf", "%s", "{{item}}"]
outcomes = ["sent"]

[[node]]
id = "verify"
after = ["notify"]
run = ["printf", "%s", "Verified"]
outcomes = ["released"]
"#, &Roots::default(), Default::default()).unwrap();
    let mut finished = Run::new("finished-run", loaded, 1);
    finished.set_clock(2000);
    finished.start();
    finished.set_clock(3000);
    finished.done("ship", "released", "Draft shipped", vec!["first recipient".into(), "second recipient".into()]).unwrap();
    let mut actions = finished.ended("ship");
    let mut dispatched = Vec::new();
    for (outcome, summary) in [("sent", "Delivered"), ("sent", "Delivered"), ("released", "Verified")] {
        let command = actions.into_iter().find_map(exec).unwrap();
        let invocation = command.resolve(directory.path());
        dispatched.push(invocation.display_command());
        finished.program_dispatched(&command.path, &invocation);
        let report = json!({ "outcome": outcome, "summary": summary }).to_string();
        actions = finished.exited(&command.path, Some(0), &report);
    }
    let mut revised = finished.loaded.clone();
    revised.graphs.get_mut(&revised.root).unwrap().nodes.retain(|node| node.id != "verify");
    finished.reconfigure(revised).unwrap();
    runs.save(&root, &finished).unwrap();
    boards.index_run(&root, &finished.id, "Shipping", finished.status.as_str()).unwrap();
    runs.save_layout(&root, &finished.id, r#"{"ship":"not a position"}"#).unwrap();

    let snapshot = |app: &Fixture, id: &str| app.snapshot(id, None, None).unwrap();
    let expected = snapshot(&app, "lead");
    let revision = expected["revision"].as_str().unwrap();
    assert!(revision.starts_with("lead:"));
    assert_eq!(revision.split(':').count(), 3);
    assert!(app.snapshot("member", Some(revision), None).is_none());
    assert!(app.snapshot("member", Some(""), None).is_some());
    assert_eq!(expected["root"], "lead");
    assert_eq!(expected["channels"], json!([
        { "name": "#main", "private": false },
        { "name": "#private", "private": true, "memberIds": ["lead", "member"] },
    ]));
    let worker = expected["members"].as_array().unwrap().iter().find(|m| m["id"] == "member").unwrap();
    assert_eq!(worker["label"], "worker");
    assert_eq!(worker["status"], "Reviewing the draft");
    assert_eq!(worker["state"], "working");
    assert!(worker["updated"].as_i64().unwrap() > 0);

    let posts = expected["posts"].as_array().unwrap();
    let [latest, first] = posts.as_slice() else { panic!("expected both board channels' posts") };
    assert_eq!(first["id"], private);
    assert_eq!(first["channel"], "#private");
    assert_eq!(first["author"], "worker");
    assert_eq!(first["body"], "Private body @user");
    assert_eq!(first["unread"], false);
    assert_eq!(first["mentioned"], true);
    assert_eq!(first["mentionCount"], 0);
    assert_eq!(first["replies"][0]["id"], private_reply);
    assert_eq!(first["replies"][0]["body"], "Private reply");
    assert_eq!(latest["id"], public);
    assert_eq!(latest["title"], "Public post");
    assert!(latest["created"].as_i64().unwrap() > 0);
    assert_eq!(latest["unread"], true);
    assert_eq!(latest["unreadCount"], 2);
    assert_eq!(latest["mentionCount"], 1);
    assert_eq!(latest["replies"][0]["id"], own_reply);
    assert_eq!(latest["replies"][0]["author"], USER);
    assert_eq!(latest["replies"][1]["id"], public_reply);
    assert_eq!(latest["replies"][1]["author"], "worker");
    assert!(latest["replies"][1]["created"].as_i64().unwrap() > 0);
    assert_eq!(latest["replies"][2]["id"], followup);

    let [finished_summary, run] = expected["runs"].as_array().unwrap().as_slice() else { panic!("expected both saved runs") };
    assert_eq!(finished_summary, &json!({
        "id": "finished-run", "title": "Shipping", "state": "finished", "outcome": "released",
        "openIncidents": 0, "detailed": false,
    }));
    let requested = serde_json::to_value(app.snapshot("lead", None, Some("finished-run")).unwrap()).unwrap();
    let finished = &requested["runs"][0];
    assert_eq!(finished["id"], "finished-run");
    assert_eq!(finished["detailed"], true);
    assert_eq!(&requested["runs"][1], run);
    assert_eq!(finished["positions"], json!({}));
    let finished_nodes = finished["nodes"].as_array().unwrap();
    let finished_node = |id: &str| finished_nodes.iter().find(|node| node["id"] == id).unwrap();
    assert_eq!(finished_node("ship"), &json!({
        "id": "ship", "label": "ship", "state": "done", "detail": "released — Draft shipped",
        "definition": { "kind": "agent", "agent": null, "harness": null, "prompt": "Ship the draft", "description": null },
        "runtime": null,
    }));
    let notify_definition = json!({
        "kind": "program", "argv": ["printf", "%s", "{{item}}"], "shell": null, "description": "Notify release recipients",
    });
    assert_eq!(finished_node("notify")["definition"], notify_definition);
    assert_eq!(finished_node("notify")["detail"], "2/2 done");
    assert!(finished_node("notify")["runtime"].is_null());
    for (id, command) in ["notify[0]", "notify[1]"].into_iter().zip(&dispatched) {
        let row = finished_node(id);
        assert_eq!(row["state"], "done");
        assert_eq!(row["detail"], "sent (exit 0) — Delivered");
        assert_eq!(row["definition"], notify_definition);
        assert_eq!(row["runtime"], json!({
            "kind": "program", "argv": null, "shell": null, "command": command, "commandState": "dispatched",
        }));
    }
    assert_eq!(finished_node("verify"), &json!({
        "id": "verify", "label": "verify", "state": "done", "detail": "released (exit 0) — Verified",
        "definition": null,
        "runtime": { "kind": "program", "argv": null, "shell": null, "command": dispatched[2], "commandState": "dispatched" },
    }));
    assert!(finished["activity"].as_array().unwrap().contains(&json!({"at": 3000, "text": "Run finished"})));
    assert_eq!(run["id"], "release-run");
    assert_eq!(run["title"], "Release review");
    assert_eq!(run["state"], "running");
    assert_eq!(run["detailed"], true);
    assert!(run["outcome"].is_null());
    assert_eq!(run["activity"][0], json!({"at": 1234, "text": "Run started"}));
    assert_eq!(run["positions"], json!({"review": [17.5, -25.0], "checks/report": [100.0, 200.0]}));
    let nodes = run["nodes"].as_array().unwrap();
    let node = |id: &str| nodes.iter().find(|node| node["id"] == id).unwrap();
    assert_eq!(node("review")["state"], "running");
    assert_eq!(node("review")["detail"], "Reviewing the draft");
    assert_eq!(node("review")["definition"], json!({
        "kind": "agent", "agent": "reviewer", "harness": null, "prompt": "Review the draft",
        "description": "Check the draft before publishing",
    }));
    assert_eq!(node("review")["runtime"], json!({
        "kind": "agent", "agent": "reviewer", "harness": "omp", "prompt": "Review the draft",
    }));
    assert_eq!(node("publish")["state"], "waiting");
    assert_eq!(node("publish")["detail"], "");
    assert_eq!(node("publish")["definition"], json!({
        "kind": "agent", "agent": null, "harness": "omp", "prompt": "Publish the draft", "description": null,
    }));
    assert!(node("publish")["runtime"].is_null());
    assert_eq!(node("checks")["definition"], json!({
        "kind": "graph", "graph": "checks", "description": "Run an inspection on request",
    }));
    assert_eq!(node("checks/report")["state"], "waiting");
    assert_eq!(node("checks/report")["detail"], "");
    assert_eq!(node("checks/report")["definition"], json!({
        "kind": "agent", "agent": null, "harness": null, "prompt": "Report your findings",
        "description": "Record the inspection result",
    }));
    assert_eq!(node("baseline/inspect")["runtime"], json!({
        "kind": "agent", "agent": null, "harness": "omp", "prompt": "Inspect the draft",
    }));
    assert_eq!(node("scan")["state"], "held");
    assert_eq!(node("scan")["detail"], "approval needed");
    assert_eq!(node("scan")["definition"], json!({
        "kind": "program", "argv": ["printf", "%s", "{{args.release}}"], "shell": null, "description": "Scan the release",
    }));
    assert_eq!(node("scan")["runtime"], json!({
        "kind": "program", "argv": ["printf", "%s", "nightly preview"], "shell": null,
        "command": pending_scan.display_command(), "commandState": "pending",
    }));
    assert_eq!(node("announce")["definition"], json!({
        "kind": "program", "argv": null, "shell": "printf '%s' \"$JAM_RUN\"", "description": null,
    }));
    let edges = run["edges"].as_array().unwrap();
    assert!(edges.contains(&json!({"from": "review", "to": "publish", "label": "after"})));
    assert!(edges.contains(&json!({"from": "review", "to": "collect", "label": "for each"})));
    assert!(edges.contains(&json!({"from": "review", "to": "checks", "label": "check", "maxVisits": 2})));
    assert!(edges.contains(&json!({"from": "checks/inspect", "to": "checks/report", "label": "ready"})));
    boards.mark_read(&root, USER, std::slice::from_ref(&followup)).unwrap();
    let updated = serde_json::to_value(app.snapshot("lead", Some(revision), None).unwrap()).unwrap();
    assert_ne!(updated["revision"], revision);
    assert_eq!(updated["posts"][0]["unreadCount"], 1);

    let read_revision = updated["revision"].as_str().unwrap();
    assert!(boards.set_presence(&root, "member", AutoState::Waiting));
    let mut updated = serde_json::to_value(app.snapshot("lead", Some(read_revision), None).unwrap()).unwrap();
    assert_ne!(updated["revision"], read_revision);
    assert_eq!(updated["revision"].as_str().unwrap().rsplit_once(':').unwrap().1, read_revision.rsplit_once(':').unwrap().1);
    assert_eq!(updated["runs"], expected["runs"]);
    let worker = updated["members"].as_array().unwrap().iter().find(|m| m["id"] == "member").unwrap();
    assert_eq!(worker["state"], AutoState::Waiting.as_str());
    assert!(app.snapshot("lead", updated["revision"].as_str(), None).is_none());

    boards.status(&root, "member", "Rechecking the draft").unwrap();
    updated = serde_json::to_value(app.snapshot("lead", updated["revision"].as_str(), None).unwrap()).unwrap();
    let review = updated["runs"][1]["nodes"].as_array().unwrap().iter().find(|node| node["id"] == "review").unwrap();
    assert_eq!(review["detail"], "Rechecking the draft");
    runs.save_layout(&root, "release-run", r#"{"review":[4,5]}"#).unwrap();
    updated = serde_json::to_value(app.snapshot("lead", updated["revision"].as_str(), None).unwrap()).unwrap();
    assert_eq!(updated["runs"][1]["positions"], json!({"review": [4.0, 5.0]}));
    
    drop(boards);
    drop(app);

    let history = Fixture::mounted(directory.path());
    let worker = updated["members"].as_array_mut().unwrap().iter_mut().find(|m| m["id"] == "member").unwrap();
    worker["state"] = json!("idle");
    let reopened = snapshot(&history, "member");
    assert_ne!(reopened["revision"], updated["revision"]);
    updated["revision"] = reopened["revision"].clone();
    assert_eq!(reopened, updated);
    assert_eq!(snapshot(&history, "lead"), updated);
    assert!(history.snapshot("lead", updated["revision"].as_str(), None).is_none());
    let empty = json!({ "root": null, "revision": "", "channels": [], "members": [], "posts": [], "runs": [] });
    assert_eq!(snapshot(&history, "unrelated"), empty);
    assert!(history.snapshot("unrelated", Some(""), None).is_none());
    assert_eq!(snapshot(&history, "unknown"), empty);
}

#[test]
fn jam_snapshot_updates_after_run_only_save_and_defaults_to_the_newest_without_a_live_run() {
    use crate::{USER, graph::{Roots, load_source}, run::{Control, Run}};

    let directory = tempfile::tempdir().unwrap();
    let app = Fixture::new(directory.path());
    let root = app.open();
    let boards = app.boards();
    let runs = app.runs();
    let loaded = load_source("[[node]]\nid='work'\nprompt='Do the work'\noutcomes=['ok']", &Roots::default(), Default::default()).unwrap();
    let mut older = Run::new("older", loaded.clone(), 1);
    older.start();
    let mut newest = Run::new("newest", loaded, 1);
    newest.control(Control::Cancel, USER);
    for run in [&older, &newest] {
        runs.save(&root, run).unwrap();
        boards.index_run(&root, &run.id, "Work", run.status.as_str()).unwrap();
    }

    let snapshot = |known: Option<&str>, detail: Option<&str>| {
        app.snapshot("lead", known, detail).map(|value| serde_json::to_value(value).unwrap())
    };
    let initial = snapshot(None, None).unwrap();
    assert_eq!(initial["runs"][0]["id"], "newest");
    assert_eq!(initial["runs"][0]["detailed"], false);
    assert_eq!(initial["runs"][1]["id"], "older");
    assert_eq!(initial["runs"][1]["detailed"], true);
    let revision = initial["revision"].as_str().unwrap();
    assert!(snapshot(Some(revision), None).is_none());

    assert!(older.set_waiting("work", Some("host capacity")));
    assert!(runs.save(&root, &older).unwrap());
    let updated = snapshot(Some(revision), None).unwrap();
    let board_prefix = revision.rsplit_once(':').unwrap().0;
    assert_eq!(updated["revision"], format!("{board_prefix}:{}", runs.revision(&root)));
    assert_eq!(updated["runs"][1]["nodes"][0]["detail"], "Waiting for host capacity");
    assert!(snapshot(updated["revision"].as_str(), None).is_none());

    older.started("work", "worker", None, None);
    older.done("work", "ok", "Work completed", Vec::new()).unwrap();
    older.ended("work");
    runs.save(&root, &older).unwrap();
    boards.index_run(&root, &older.id, "Work", older.status.as_str()).unwrap();
    let default = snapshot(updated["revision"].as_str(), None).unwrap();
    assert_eq!(default["runs"][0]["id"], "newest");
    assert_eq!(default["runs"][0]["detailed"], true);
    assert_eq!(default["runs"][1], json!({
        "id": "older", "title": "Work", "state": "finished", "outcome": "ok",
        "openIncidents": 0, "detailed": false,
    }));

    let requested = snapshot(None, Some("older")).unwrap();
    assert_eq!(requested["runs"][0], default["runs"][0]);
    assert_eq!(requested["runs"][1]["id"], "older");
    assert_eq!(requested["runs"][1]["detailed"], true);
    assert_eq!(requested["runs"][1]["nodes"][0]["detail"], "ok — Work completed");
    
}
