use super::{TestApp, decision, finish, hooks, jam, project_file, record, wait_node};
use omgui_jam::graph::NodeKind;
use omgui_jam::run::{NodeState, Source};

const CHILD: &str = r#"
[interface]
outcomes = ['ok']
[[node]]
id = 'review'
agent = 'test-folder-scope-reviewer'
prompt = 'Review the nested graph.'
outcomes = ['ok']
"#;

const PARENT: &str = r#"
[[node]]
id = 'nested'
graph = 'component'
"#;

fn save_jams(test: &TestApp, root: &str, parent: &str) {
    project_file(test, root, "jams/pipeline/pipeline.jam", parent);
    project_file(test, root, "jams/component/component.jam", CHILD);
}

fn bundle_agent(test: &TestApp, root: &str, dir: &str, model: &str, effort: &str, body: &str) {
    project_file(test, root, &format!("{dir}/agents/test-folder-scope-reviewer.md"), &format!(
        "---\nname: test-folder-scope-reviewer\nmodel: {model}\nthinkingLevel: {effort}\n---\n{body}\n"
    ));
}

fn start_jam(test: &mut TestApp, root: &str) {
    test.app.services.boards.create(root, "lead", "ask").unwrap();
    let task = {
        let _entered = test.runtime.enter();
        (hooks::jam(&test.app).start_config)(&mut test.app, root, "pipeline", Default::default(), false).unwrap()
    };
    test.run(task);
}

#[test]
fn nested_jam_launches_an_agent_defined_only_by_the_child() {
    let (mut test, root) = jam();
    save_jams(&test, &root, PARENT);
    bundle_agent(&test, &root, "jams/component", "test/component", "high", "Component-only instructions.");
    start_jam(&mut test, &root);
    wait_node(&mut test, &root, "nested/review");
    assert!(test.harness.seen().prompts.iter().any(|prompt| {
        prompt.starts_with("Component-only instructions.\n\nReview the nested graph.")
    }));

    let run = record(&test.app, &root);
    let edited = format!("description = 'Revised pipeline'\n{PARENT}");
    assert!((hooks::jam(&test.app).graph_validate)(&test.app, &root, &run, &edited).is_empty());
    let task = {
        let _entered = test.runtime.enter();
        (hooks::jam(&test.app).graph_apply)(&mut test.app, &root, Some(&run.id), &edited, false, None).unwrap()
    };
    test.run(task);
    assert_eq!(record(&test.app, &root).loaded.top().description, "Revised pipeline");
}

#[test]
fn nested_jam_collision_uses_each_owning_folder_before_and_after_restore() {
    let (mut test, root) = jam();
    let parent = format!("{PARENT}\n[[node]]\nid = 'review'\nagent = 'test-folder-scope-reviewer'\nprompt = 'Review the top graph.'\noutcomes = ['ok']\n");
    save_jams(&test, &root, &parent);
    bundle_agent(&test, &root, ".", "test/project", "low", "Project instructions.");
    bundle_agent(&test, &root, "jams/pipeline", "test/pipeline", "medium", "Pipeline instructions.");
    bundle_agent(&test, &root, "jams/component", "test/component", "high", "Component instructions.");
    start_jam(&mut test, &root);
    let mut previous = [String::new(), String::new()];
    for launch in 1..=2 {
        for (previous, (path, model, effort, prompt)) in previous.iter_mut().zip([
            ("review", "test/pipeline", "medium", "Pipeline instructions.\n\nReview the top graph."),
            ("nested/review", "test/component", "high", "Component instructions.\n\nReview the nested graph."),
        ]) {
            test.until("the scoped worker has a new open turn", |app| {
                record(app, &root).nodes.iter().find(|row| row.path == path)
                    .and_then(|row| row.session.as_deref())
                    .is_some_and(|id| id != previous.as_str() && decision(app, id, 1).is_some())
            });
            let run = record(&test.app, &root);
            let row = run.nodes.iter().find(|row| row.path == path).unwrap();
            let graph = run.scope_graph(&row.instance).unwrap();
            let node = graph.nodes.iter().find(|node| node.id == row.node).unwrap();
            let NodeKind::Agent(agent) = &node.kind else { panic!("expected an agent node") };
            assert_eq!(run.effective_model(graph, agent, None), Some((model, Source::Agent)));
            assert_eq!(run.effective_effort(graph, agent, None), Some((effort, Source::Agent)));

            let worker = row.session.as_deref().unwrap();
            let seen = test.harness.seen();
            let config = seen.configs.iter().find(|config| config.session_id == worker).unwrap();
            assert_eq!(config.model.as_deref(), Some(model));
            assert_eq!(config.effort.as_deref(), Some(effort));
            assert_eq!(seen.prompts.iter().filter(|text| text.starts_with(prompt)).count(), launch);
            worker.clone_into(previous);
        }
        if launch == 1 { test = test.reopen_booted(); }
    }
}

#[test]
fn retained_worker_restart_keeps_original_bundle_role() {
    let (mut test, root) = jam();
    let parent = |bundle| PARENT.replace("component", bundle);
    project_file(&test, &root, "jams/pipeline/pipeline.jam", &parent("a"));
    for (bundle, model, effort, body, prompt) in [
        ("a", "test/a", "high", "Bundle A instructions.", "Review bundle A."),
        ("b", "test/b", "low", "Bundle B instructions.", "Review bundle B."),
    ] {
        let source = format!(r#"
[interface]
outcomes = ['ok']
[[node]]
id = 'prepare'
prompt = 'Prepare the review.'
outcomes = ['ready']
[[node]]
id = 'review'
agent = 'test-folder-scope-reviewer'
prompt = '{prompt}'
outcomes = ['ok']
[[edge]]
from = 'prepare'
on = 'ready'
to = 'review'
[[edge]]
from = 'review'
on = 'ok'
to = 'review'
max_visits = 1
"#);
        let dir = format!("jams/{bundle}");
        project_file(&test, &root, &format!("{dir}/{bundle}.jam"), &source);
        bundle_agent(&test, &root, &dir, model, effort, body);
    }
    start_jam(&mut test, &root);
    let prepare = wait_node(&mut test, &root, "nested/prepare");
    finish(&mut test, &prepare, "ready", "Ready for review.", &[]);
    let path = "nested/review";
    let previous = wait_node(&mut test, &root, path);
    let run = record(&test.app, &root);
    let row = |run: &omgui_jam::run::Run| run.nodes.iter().position(|row| row.path == path).unwrap();
    let original = &run.nodes[row(&run)];
    let task = {
        let _entered = test.runtime.enter();
        (hooks::jam(&test.app).graph_apply)(&mut test.app, &root, Some(&run.id), &parent("b"), false, None).unwrap()
    };
    test.run(task);
    let edited = record(&test.app, &root);
    assert_eq!(&edited.nodes[row(&edited)], original);
    assert_eq!(original.state, NodeState::Running);
    assert_eq!(original.session.as_deref(), Some(previous.as_str()));

    let mut test = test.reopen_booted();
    test.until("the retained review restarts in a new session", |app| {
        let run = record(app, &root);
        run.nodes[row(&run)].session.as_deref().is_some_and(|id| id != previous && decision(app, id, 1).is_some())
    });
    let restored = record(&test.app, &root);
    let retained = &restored.nodes[row(&restored)];
    assert_eq!(retained.visits, original.visits);
    let worker = retained.session.as_deref().unwrap();
    let seen = test.harness.seen();
    let config = seen.configs.iter().find(|config| config.session_id == worker).unwrap();
    assert_eq!(config.model.as_deref(), Some("test/a"));
    assert_eq!(config.effort.as_deref(), Some("high"));
    assert_eq!(seen.prompts.iter().filter(|prompt| prompt.starts_with("Bundle A instructions.\n\nReview bundle A.")).count(), 2);

    finish(&mut test, worker, "ok", "Reviewed.", &[]);
    let worker = wait_node(&mut test, &root, "nested/review@2");
    let seen = test.harness.seen();
    let config = seen.configs.iter().find(|config| config.session_id == worker).unwrap();
    assert_eq!(config.model.as_deref(), Some("test/b"));
    assert_eq!(config.effort.as_deref(), Some("low"));
    assert!(seen.prompts.iter().any(|prompt| prompt.starts_with("Bundle B instructions.\n\nReview bundle B.")));
}
