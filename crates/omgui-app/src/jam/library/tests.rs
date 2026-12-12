use super::*;
use omgui_bus::NodeKey;
use omgui_core::{Draft, ElementKind, NodeId, PatchSink, attr};
use omgui_jam::run::NodeState;
use serde_json::{Value, json};

const SESSION: &str = "saved-session";
const GRAPH: &str = "# Preserve exact comments, quotes, and whitespace.\n[[node]]\nid = 'check_route'\nrun = ['touch', 'unapproved']\noutcomes = ['pass', 'fail']\n\n[[node]]\nid = 'receipt'\nrun = ['printf', 'receipt']\noutcomes = ['pass']\n\n[[edge]]\nfrom = 'check_route'\non = 'pass'\nto = 'receipt'\n";

struct Project {
    dir: tempfile::TempDir,
    app: Application,
}

impl Project {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let app = Application::open_local(dir.path().join("data"), NodeKey([1; 32]), "local-node".into()).unwrap();
        app.config().edit(|config| {
            config.jam.permissions = "ask".into();
            config.interop.enabled = true;
            config.interop.max_live = 1;
        }).unwrap();
        let cwd = dir.path().join("project");
        fs::create_dir(&cwd).unwrap();
        let writer = app.library().create(SESSION).unwrap().writer;
        writer.commit(Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
            (attr::ID, omgui_core::Value::from(SESSION)), (attr::HARNESS, "omp".into()), (attr::NODE, app.node().into()),
            (attr::PROJECT, "project".into()), (attr::CWD, cwd.to_str().unwrap().into()), (attr::CREATED, 1_i64.into()),
        ], "")).unwrap();
        app.library().close(SESSION).unwrap();
        let settings = app.data_dir().join("projects");
        fs::create_dir_all(&settings).unwrap();
        fs::write(settings.join("project.json"), json!({"jam": {"project_dir": "workflows"}}).to_string()).unwrap();
        Self { dir, app }
    }

    fn cwd(&self) -> PathBuf { self.dir.path().join("project") }

    fn put(&self, relative: &str, source: &str) -> PathBuf {
        let path = self.cwd().join("workflows").join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, source).unwrap();
        path
    }

    fn call(&self, request: Value) -> Result<Value, String> {
        self.app.session_jam_library(SESSION, &request.to_string()).map(|result| serde_json::from_str(&result).unwrap())
    }
}

#[test]
fn jam_library_opens_and_saves_an_exact_project_copy_without_a_board() {
    let project = Project::new();
    let source = GRAPH.replace('\n', "\r\n");
    let original = project.put("routes.toml", &source);
    let global = project.app.data_dir().join("jams");
    fs::create_dir_all(&global).unwrap();
    fs::write(global.join("global.toml"), GRAPH).unwrap();

    assert_eq!(project.call(json!({"kind": "list"})).unwrap(), json!({"names": ["routes"]}));
    assert!(project.call(json!({"kind": "open", "name": "global"})).is_err());
    assert_eq!(project.call(json!({"kind": "open", "name": "routes"})).unwrap()["source"], source.as_str());
    let edited = source.replace("on = 'pass'", "on = 'fail'");
    assert!(project.call(json!({"kind": "save", "from": "routes", "name": "broken", "source": edited.replace("to = 'receipt'", "to = 'absent'")})).is_err());
    assert!(!original.with_file_name("broken.toml").exists());
    assert_eq!(project.call(json!({"kind": "save", "from": "routes", "name": "fallback", "source": edited})).unwrap()["names"], json!(["fallback", "routes"]));
    assert_eq!(project.call(json!({"kind": "open", "name": "fallback"})).unwrap()["source"], edited.as_str());
    assert!(project.call(json!({"kind": "save", "from": "fallback", "name": "routes", "source": edited})).is_err());
    assert_eq!(fs::read_to_string(original).unwrap(), source);
    assert!(!project.app.orchestration_boards().unwrap().exists(SESSION));
    assert!(!project.cwd().join("unapproved").exists());
}

#[tokio::test]
async fn jam_library_only_runs_current_source_and_keeps_ask_first_and_the_live_run() {
    let project = Project::new();
    let saved = project.put("routes.toml", GRAPH);
    let old = project.call(json!({"kind": "open", "name": "routes"})).unwrap()["source"].clone();
    let current = GRAPH.replace("on = 'pass'", "on = 'fail'");
    fs::write(saved, &current).unwrap();
    let refused = project.call(json!({"kind": "run", "name": "routes", "source": old})).unwrap_err();
    assert!(refused.contains("Reopen"), "{refused}");
    assert!(!project.app.orchestration_boards().unwrap().exists(SESSION));

    project.call(json!({"kind": "run", "name": "routes", "source": current})).unwrap();
    let boards = project.app.orchestration_boards().unwrap();
    let board = boards.load(SESSION).unwrap();
    let id = &board.live_run().unwrap().id;
    let run = project.app.jam_run(SESSION, id).unwrap();
    assert_eq!(run.nodes[0].state, NodeState::Held);
    assert_eq!(run.loaded.top().edges[0].on, "fail");
    assert!(board.approved.is_empty());
    let refused = project.call(json!({"kind": "run", "name": "routes", "source": current})).unwrap_err();
    assert!(refused.contains("already live"), "{refused}");
    assert_eq!(&boards.load(SESSION).unwrap().live_run().unwrap().id, id);
    assert!(!project.cwd().join("unapproved").exists());
    project.app.shutdown().await.unwrap();
}

#[test]
fn jam_library_copies_bundle_assets_and_validates_at_the_new_location() {
    let project = Project::new();
    let main = "# bundle\nargs = { target = 'required' }\n[[node]]\nid = 'check_route'\ngraph = 'child'\n";
    let child = "[interface]\noutcomes = ['pass']\n[[node]]\nid = 'check'\nrun = ['script.sh']\noutcomes = ['pass']\n";
    let original = project.put("routes/routes.jam", main);
    project.put("routes/child.jam", child);
    project.put("routes/script.sh", "printf 'hello'\n");
    project.put("routes.toml", GRAPH);
    assert_eq!(project.call(json!({"kind": "open", "name": "routes"})).unwrap()["source"], main);
    let edited = main.replace("# bundle", "# copy");
    project.call(json!({"kind": "save", "from": "routes", "name": "copy", "source": edited})).unwrap();
    let jams = original.parent().unwrap().parent().unwrap();
    assert_eq!(fs::read_to_string(jams.join("copy/copy.jam")).unwrap(), edited);
    assert_eq!(fs::read_to_string(jams.join("copy/child.jam")).unwrap(), child);
    assert_eq!(fs::read_to_string(jams.join("copy/script.sh")).unwrap(), "printf 'hello'\n");
    assert!(!jams.join("copy/routes.jam").exists());
    assert_eq!(fs::read_to_string(&original).unwrap(), main);

    // Publishing this name would shadow a global graph and turn the child into a recursive inclusion.
    let global = project.app.data_dir().join("jams");
    fs::create_dir_all(&global).unwrap();
    fs::write(global.join("fallback.toml"), child).unwrap();
    let recursive = edited.replace("graph = 'child'", "graph = 'fallback'");
    let error = project.call(json!({"kind": "save", "from": "routes", "name": "fallback", "source": recursive})).unwrap_err();
    assert!(error.contains("recursive inclusion"), "{error}");
    assert!(!jams.join("fallback").exists());
}

#[test]
fn jam_library_does_not_clobber_an_entry_created_during_validation() {
    let project = Project::new();
    let original = project.put("routes.toml", GRAPH);
    let dir = original.parent().unwrap();
    let changed = GRAPH.replace("on = 'pass'", "on = 'fail'");
    let error = folder::save_source_as(&changed, &original, dir, "copy", |entry| {
        fs::write(entry, GRAPH).unwrap();
        Ok(())
    }).unwrap_err();
    assert!(error.contains("copy.toml"), "{error}");
    assert_eq!(fs::read_to_string(dir.join("copy.toml")).unwrap(), GRAPH);

    let original = project.put("bundled/bundled.jam", GRAPH);
    let error = folder::save_source_as(&changed, &original, dir, "raced", |entry| {
        fs::remove_dir(entry).unwrap();
        fs::write(entry, GRAPH).unwrap();
        Ok(())
    }).unwrap_err();
    assert!(error.contains("raced.jam"), "{error}");
    assert_eq!(fs::read_to_string(dir.join("raced/raced.jam")).unwrap(), GRAPH);
}

#[cfg(unix)]
#[test]
fn jam_library_rejects_traversal_and_external_symlinks() {
    use std::os::unix::fs::symlink;

    let project = Project::new();
    let original = project.put("routes.toml", GRAPH);
    let jams = original.parent().unwrap();
    let outside = project.dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let foreign = outside.join("alias.toml");
    fs::write(&foreign, GRAPH).unwrap();
    symlink(&foreign, jams.join("alias.toml")).unwrap();
    symlink(&outside, jams.join("external")).unwrap();
    assert_eq!(project.call(json!({"kind": "list"})).unwrap()["names"], json!(["routes"]));
    assert!(project.call(json!({"kind": "open", "name": "alias"})).is_err());
    for name in ["../escaped", "external/created", "alias", "external"] {
        assert!(project.call(json!({"kind": "save", "from": "routes", "name": name, "source": GRAPH})).is_err(), "{name}");
    }
    assert_eq!(fs::read_to_string(foreign).unwrap(), GRAPH);
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
    assert!(!project.cwd().join("escaped.toml").exists());

    fs::rename(jams, project.cwd().join("moved")).unwrap();
    symlink(&outside, jams).unwrap();
    assert!(project.call(json!({"kind": "list"})).is_err());
}
