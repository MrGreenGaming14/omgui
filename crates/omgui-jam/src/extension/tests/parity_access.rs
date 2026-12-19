use super::*;
use crate::{graph::NodeKind, run::{NodeState, Source}};

const ROOT: &str = "lead";

struct Access {
    app: Fixture,
    dir: tempfile::TempDir,
}

impl Access {
    fn new(mode: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let app = Fixture::new(dir.path());
        app.boards().create(ROOT, "lead", mode).unwrap();
        Self { app, dir }
    }

    fn project_file(&self, name: &str, text: &str) {
        let file = name.split('/').fold(self.dir.path().join(".omp"), |path, part| path.join(part));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn start(&self, name: &str) {
        self.app.request(ExtensionCall::Command {
            session: ROOT.into(), name: "jammin".into(), text: format!("jammin {name}"),
            args: name.into(), origin: crate::USER.into(),
        }).unwrap();
    }

    fn library(&self, kind: &str, run: &str, source: &str) -> Value {
        self.app.action(ROOT, "jamLibrary", json!({"request":{
            "kind":kind, "run":run, "source":source
        }}), true).unwrap()
    }

    fn reopen(&self) {
        self.app.request(ExtensionCall::Deactivate {}).unwrap();
        self.app.request(ExtensionCall::Activate {}).unwrap();
    }

    fn child(&self, path: &str, previous: Option<&str>) -> String {
        while !self.app.host.borrow().queue.is_empty() {
            assert_eq!(self.app.admit(true), "launched");
        }
        let node = self.app.latest().nodes.into_iter().find(|node| node.path == path).unwrap();
        assert_eq!(node.state, NodeState::Running);
        let worker = node.session.unwrap();
        assert_ne!(Some(worker.as_str()), previous);
        worker
    }

    fn check_launch(&self, worker: &str, model: &str, effort: &str, prompt: &str, count: usize) {
        let host = self.app.host.borrow();
        let index = worker.strip_prefix("worker-").unwrap().parse::<usize>().unwrap() - 1;
        let args = &host.launches[index];
        assert_eq!(args["model"], model);
        assert_eq!(args["effort"], effort);
        assert!(args["task"].as_str().unwrap().starts_with(prompt));
        assert_eq!(host.launches.iter().filter(|args| args["task"].as_str().unwrap().starts_with(prompt)).count(), count);
    }
}

#[test]
fn folder_jam_agents_come_from_its_agents_folder() {
    let test = Access::new("tools");
    test.project_file("jams/fix/fix.jam", "[[node]]\nid = 'worker'\nagent = 'fixer'\nprompt = 'Fix the build.'\noutcomes = ['ok']\n");
    test.project_file("jams/fix/agents/fixer.md", "---\nname: fixer\n---\nBundled fixer instructions.\n");
    test.start("fix");
    test.child("worker", None);
    assert!(test.app.host.borrow().launches.iter().any(|args| {
        let prompt = args["task"].as_str().unwrap();
        prompt.contains("Bundled fixer instructions.") && prompt.contains("Fix the build.")
    }));
}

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

fn save_jams(test: &Access, parent: &str) {
    test.project_file("jams/pipeline/pipeline.jam", parent);
    test.project_file("jams/component/component.jam", CHILD);
}

fn bundle_agent(test: &Access, dir: &str, model: &str, effort: &str, body: &str) {
    test.project_file(&format!("{dir}/agents/test-folder-scope-reviewer.md"), &format!(
        "---\nname: test-folder-scope-reviewer\nmodel: {model}\nthinkingLevel: {effort}\n---\n{body}\n"
    ));
}

#[test]
fn nested_jam_launches_an_agent_defined_only_by_the_child() {
    let test = Access::new("ask");
    save_jams(&test, PARENT);
    bundle_agent(&test, "jams/component", "test/component", "high", "Component-only instructions.");
    test.start("pipeline");
    test.child("nested/review", None);
    assert!(test.app.host.borrow().launches.iter().any(|args| {
        args["task"].as_str().unwrap().starts_with("Component-only instructions.\n\nReview the nested graph.")
    }));

    let run = test.app.latest();
    let edited = format!("description = 'Revised pipeline'\n{PARENT}");
    assert!(test.library("validate", &run.id, &edited).as_array().unwrap().is_empty());
    test.library("apply", &run.id, &edited);
    assert_eq!(test.app.latest().loaded.top().description, "Revised pipeline");
}

#[test]
fn nested_jam_collision_uses_each_owning_folder_before_and_after_restore() {
    let test = Access::new("ask");
    let parent = format!("{PARENT}\n[[node]]\nid = 'review'\nagent = 'test-folder-scope-reviewer'\nprompt = 'Review the top graph.'\noutcomes = ['ok']\n");
    save_jams(&test, &parent);
    bundle_agent(&test, ".", "test/project", "low", "Project instructions.");
    bundle_agent(&test, "jams/pipeline", "test/pipeline", "medium", "Pipeline instructions.");
    bundle_agent(&test, "jams/component", "test/component", "high", "Component instructions.");
    test.start("pipeline");
    let mut previous = [None::<String>, None];
    for launch in 1..=2 {
        for (previous, (path, model, effort, prompt)) in previous.iter_mut().zip([
            ("review", "test/pipeline", "medium", "Pipeline instructions.\n\nReview the top graph."),
            ("nested/review", "test/component", "high", "Component instructions.\n\nReview the nested graph."),
        ]) {
            let worker = test.child(path, previous.as_deref());
            let run = test.app.latest();
            let row = run.nodes.iter().find(|row| row.path == path).unwrap();
            let graph = run.scope_graph(&row.instance).unwrap();
            let node = graph.nodes.iter().find(|node| node.id == row.node).unwrap();
            let NodeKind::Agent(agent) = &node.kind else { panic!("expected an agent node") };
            assert_eq!(run.effective_model(graph, agent, None), Some((model, Source::Agent)));
            assert_eq!(run.effective_effort(graph, agent, None), Some((effort, Source::Agent)));

            test.check_launch(&worker, model, effort, prompt, launch);
            *previous = Some(worker);
        }
        if launch == 1 {
            test.reopen();
        }
    }
}

#[test]
fn retained_worker_restart_keeps_original_bundle_role() {
    let test = Access::new("ask");
    let parent = |bundle| PARENT.replace("component", bundle);
    test.project_file("jams/pipeline/pipeline.jam", &parent("a"));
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
        test.project_file(&format!("{dir}/{bundle}.jam"), &source);
        bundle_agent(&test, &dir, model, effort, body);
    }
    test.start("pipeline");
    let prepare = test.child("nested/prepare", None);
    test.app.done(&prepare, "ready");
    let path = "nested/review";
    let previous = test.child(path, None);
    let run = test.app.latest();
    let row = |run: &Run| run.nodes.iter().position(|row| row.path == path).unwrap();
    let original = &run.nodes[row(&run)];
    test.library("apply", &run.id, &parent("b"));
    let edited = test.app.latest();
    assert_eq!(&edited.nodes[row(&edited)], original);
    assert_eq!(original.state, NodeState::Running);
    assert_eq!(original.session.as_deref(), Some(previous.as_str()));

    test.reopen();
    let worker = test.child(path, Some(&previous));
    let restored = test.app.latest();
    let retained = &restored.nodes[row(&restored)];
    assert_eq!(retained.visits, original.visits);
    test.check_launch(&worker, "test/a", "high", "Bundle A instructions.\n\nReview bundle A.", 2);

    test.app.done(&worker, "ok");
    let worker = test.child("nested/review@2", None);
    test.check_launch(&worker, "test/b", "low", "Bundle B instructions.\n\nReview bundle B.", 1);
}
