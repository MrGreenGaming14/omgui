use super::*;

const NODE: &str = "[[node]]\nid = 'a'\nprompt = 'run'\noutcomes = ['ok']\n";
const INSTANCE: &str = "[[node]]\nid = 'instance'\ngraph = 'child'\n";
const CHILD: &str = "[interface]\nargs = { x = 'required' }\noutcomes = ['ok']\n";

struct Jams {
    dir: tempfile::TempDir,
    roots: Roots,
}

impl Jams {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = omgui_util::fs::canonicalize(dir.path()).unwrap();
        let project = base.join("project/.omp/jams");
        let global = base.join("global/jams");
        for path in [&project, &global] { std::fs::create_dir_all(path).unwrap(); }
        Self { dir, roots: Roots { project: Some(project), global, ..Roots::default() } }
    }

    fn put(&self, name: &str, text: &str) -> PathBuf {
        let path = self.roots.global.join(format!("{name}.toml"));
        std::fs::write(&path, text).unwrap();
        path
    }

    fn load(&self, name: &str) -> Result<Loaded, Vec<LoadError>> { load(name, &self.roots, BTreeMap::new()) }
}

fn location(errors: Vec<LoadError>, file: &Path, line: usize, message: &str) {
    assert!(errors.iter().any(|error| error.file == file && error.line == line && error.message.contains(message)),
        "expected {}:{line}: {message}, got {errors:?}", file.display());
}

fn parse_error(text: &str, line: usize, message: &str) {
    let file = Path::new("example.toml");
    location(parse(file, text).unwrap_err(), file, line, message);
}

#[test]
fn agent_execution_modes_round_trip_and_reject_non_agent_uses() {
    let path = Path::new("example.toml");
    for (suffix, expected, independent) in [
        ("", Execution::Auto, false),
        ("execution = 'auto'\nindependent = true", Execution::Auto, true),
        ("execution = 'native'", Execution::Native, false),
        ("execution = 'session'\nindependent = true", Execution::Session, true),
    ] {
        let graph = parse(path, &format!("{NODE}{suffix}")).unwrap();
        let NodeKind::Agent(agent) = &graph.nodes[0].kind else { panic!("expected agent") };
        assert_eq!((agent.execution, agent.independent), (expected, independent));
        assert_eq!(parse(path, &to_toml(&graph)).unwrap(), graph);
    }
    parse_error(&format!("{NODE}execution = 'unknown'\n"), 5, "execution: expected");
    parse_error(&format!("{NODE}independent = 'true'\n"), 5, "independent: expected a boolean");
    parse_error(&format!("{INSTANCE}execution = 'native'\n"), 4, "execution cannot be used with graph");
    parse_error("[[node]]\nid = 'a'\nrun = 'true'\nindependent = true\n", 4, "independent cannot be used with run");
}

#[test]
fn unknown_edge_endpoints() {
    let file = Path::new("example.toml");
    let errors = parse(file, &format!("{NODE}\n[[edge]]\nfrom = 'ghost'\non = 'ok'\nto = 'lost'\n")).unwrap_err();
    location(errors.clone(), file, 7, "unknown node \"ghost\"");
    location(errors, file, 9, "unknown node \"lost\"");
}

#[test]
fn unknown_after_node() {
    parse_error(&format!("{NODE}after = [\n 'ghost',\n]\n"), 5, "unknown node \"ghost\"");
}

#[test]
fn unknown_for_each_node() {
    parse_error(&format!("{NODE}for_each = 'ghost.items'\n"), 5, "unknown node \"ghost\"");
}

#[test]
fn unknown_template_node() {
    parse_error("[[node]]\nid = 'a'\nprompt = \"\"\"\nShow {{ghost.summary}}.\n\"\"\"\n", 3, "unknown node \"ghost\"");
}

#[test]
fn unknown_template_arg() {
    parse_error("[[node]]\nid = 'a'\nprompt = 'Show {{args.ghost}}.'\n", 3, "unknown argument \"ghost\"");
}

#[test]
fn item_outside_fanout() {
    parse_error(&format!("{INSTANCE}args = {{ x = '{{{{ item }}}}' }}\n"), 4, "{{item}} requires for_each");
}

#[test]
fn unknown_edge_outcome() {
    parse_error(&format!("{NODE}[[edge]]\nfrom = 'a'\non = 'missing'\nto = 'a'\nmax_visits = 1\n"), 7, "unknown outcome \"missing\"");
}

#[test]
fn unknown_agent() {
    let jams = Jams::new();
    let file = jams.put("root", &format!("{NODE}agent = 'ghost'\n"));
    location(jams.load("root").unwrap_err(), &file, 5, "unknown agent \"ghost\"");
}

#[test]
fn unbounded_cycle_through_after() {
    parse_error(&format!("{NODE}[[node]]\nid = 'b'\nprompt = 'review'\nafter = ['a']\noutcomes = ['retry']\n\n[[edge]]\nfrom = 'b'\non = 'retry'\nto = 'a'\n"), 11, "requires max_visits");
}

#[test]
fn unbounded_cycle_through_edges() {
    parse_error(&format!("{NODE}[[node]]\nid = 'b'\nprompt = 'review'\noutcomes = ['retry']\n[[edge]]\nfrom = 'a'\non = 'ok'\nto = 'b'\n[[edge]]\nfrom = 'b'\non = 'retry'\nto = 'a'\n"), 13, "requires max_visits");
}

#[test]
fn unsupported_harness() {
    parse_error(&format!("{NODE}harness = 'claude'\n"), 5, "unsupported harness");
}

#[test]
fn unsupported_access() {
    parse_error(&format!("{NODE}access = 'write'\n"), 5, "unsupported access");
}

#[test]
fn canonical_agent_access_levels_load_and_round_trip() {
    let jams = Jams::new();
    for level in AccessLevel::ALL {
        let access = level.as_str();
        let source = format!("{NODE}access = '{access}'\n");
        let path = jams.put("agent", &source);
        let loaded = jams.load("agent").unwrap();
        let graph = loaded.top();
        let NodeKind::Agent(agent) = &graph.nodes[0].kind else { panic!("expected agent") };
        assert_eq!(agent.access.as_deref(), Some(access));
        assert_eq!(parse(&path, &to_toml(graph)).unwrap(), *graph);
    }
}

#[test]
fn unsupported_isolation() {
    parse_error(&format!("{NODE}isolation = 'separate'\n"), 5, "unsupported isolation");
}

#[test]
fn agent_cwd_round_trips_and_checks_its_template() {
    let file = Path::new("example.toml");
    let graph = parse(file, &format!("args = {{ issue = 'required' }}\n{NODE}cwd = '.claude/worktrees/{{{{args.issue}}}}'\n")).unwrap();
    let NodeKind::Agent(agent) = &graph.nodes[0].kind else { panic!("expected agent") };
    assert_eq!(agent.cwd.as_deref(), Some(".claude/worktrees/{{args.issue}}"));
    assert_eq!(parse(file, &to_toml(&graph)).unwrap(), graph);
    parse_error(&format!("{NODE}cwd = 'wt/{{{{args.ghost}}}}'\n"), 5, "unknown argument \"ghost\"");
}

#[test]
fn cwd_rejected_where_it_cannot_apply() {
    parse_error(&format!("{NODE}cwd = ' '\n"), 5, "cwd must not be empty");
    parse_error(&format!("{NODE}isolation = 'worktree'\ncwd = 'wt'\n"), 6, "cwd cannot be used with isolation");
    parse_error("[[node]]\nid = 'a'\nrun = 'true'\ncwd = 'wt'\n", 4, "cwd cannot be used with run");
    parse_error(&format!("{INSTANCE}cwd = 'wt'\n"), 4, "cwd cannot be used with graph");
}

#[test]
fn agent_model_selectors_and_effort_round_trip() {
    let mut jams = Jams::new();
    jams.roots.roles = Some(vec!["slow".into()]);
    for selector in ["@slow", "@slow:high", "anthropic/sonnet:high"] {
        let path = jams.put("agent", &format!("{NODE}model = '{selector}'\neffort = 'high'\n"));
        let loaded = jams.load("agent").unwrap();
        let graph = loaded.top();
        let NodeKind::Agent(agent) = &graph.nodes[0].kind else { panic!("expected agent") };
        assert_eq!(agent.model.as_deref(), Some(selector));
        assert_eq!(agent.effort.as_deref(), Some("high"));
        assert_eq!(parse(&path, &to_toml(graph)).unwrap(), *graph);
    }
}

#[test]
fn invalid_agent_settings_point_at_the_field_and_node() {
    let mut jams = Jams::new();
    jams.roots.roles = Some(vec!["slow".into(), "review".into()]);
    let path = jams.put("agent", &format!("{NODE}model = '@slow:unknown'\neffort = 'turbo'\n"));
    let errors = jams.load("agent").unwrap_err();
    assert!(errors.iter().all(|e| e.node.as_deref() == Some("a")));
    location(errors.clone(), &path, 5, "invalid model selector");
    location(errors, &path, 6, "unknown effort");

    jams.put("agent", &format!("{NODE}model = '@missing:high'\n"));
    let errors = jams.load("agent").unwrap_err();
    assert_eq!(errors[0].node.as_deref(), Some("a"));
    location(errors, &path, 5, "unknown model role @missing; available roles: slow, review");

    jams.roots.roles = None;
    assert!(jams.load("agent").is_ok());
}

#[test]
fn duplicate_node_id() {
    parse_error(&format!("{NODE}\n{NODE}"), 7, "duplicate node id \"a\"");
}

#[test]
fn root_required_arg() {
    let jams = Jams::new();
    let file = jams.put("root", &format!("# root\nargs = {{ x = 'required' }}\n{NODE}"));
    location(jams.load("root").unwrap_err(), &file, 2, "required argument \"x\"");
}

#[test]
fn interface_required_arg_at_root() {
    let jams = Jams::new();
    let file = jams.put("root", CHILD);
    location(jams.load("root").unwrap_err(), &file, 2, "required argument \"x\"");
}

#[test]
fn instance_required_arg() {
    let jams = Jams::new();
    jams.put("child", CHILD);
    let file = jams.put("root", &format!("{INSTANCE}args = {{}}\n"));
    location(jams.load("root").unwrap_err(), &file, 4, "required argument \"x\"");
}

#[test]
fn instance_without_args_points_to_its_table() {
    let jams = Jams::new();
    jams.put("child", CHILD);
    let file = jams.put("root", &format!("# comment\n\n{INSTANCE}"));
    location(jams.load("root").unwrap_err(), &file, 3, "required argument \"x\"");
}

#[test]
fn instance_outcome_not_exported() {
    let jams = Jams::new();
    jams.put("child", CHILD);
    let file = jams.put("root", &format!("{INSTANCE}args = {{ x = '123' }}\noutcomes = ['ghost']\n"));
    location(jams.load("root").unwrap_err(), &file, 5, "outcome \"ghost\" is not");
}

#[test]
fn instance_edge_outcome_not_exported() {
    let jams = Jams::new();
    jams.put("child", CHILD);
    let file = jams.put("root", &format!("{NODE}{INSTANCE}args = {{ x = '123' }}\n[[edge]]\nfrom = 'instance'\non = 'ghost'\nto = 'a'\n"));
    location(jams.load("root").unwrap_err(), &file, 11, "edge outcome \"ghost\" is not");
}

#[test]
fn instance_requires_interface() {
    let jams = Jams::new();
    jams.put("child", NODE);
    let file = jams.put("root", INSTANCE);
    location(jams.load("root").unwrap_err(), &file, 3, "has no [interface]");
}

#[test]
fn direct_inclusion() {
    let jams = Jams::new();
    let file = jams.put("child", INSTANCE);
    location(jams.load("child").unwrap_err(), &file, 3, "recursive inclusion");
}

#[test]
fn transitive_inclusion() {
    let jams = Jams::new();
    jams.put("root", INSTANCE);
    let file = jams.put("child", "[interface]\noutcomes = ['ok']\n[[node]]\nid = 'again'\ngraph = 'root'\n");
    location(jams.load("root").unwrap_err(), &file, 5, "recursive inclusion");
}

#[test]
fn same_reference_name_as_root_in_a_different_file_is_not_recursive() {
    let jams = Jams::new();
    jams.put("step", "[[node]]\nid = 'entry'\ngraph = 'bundle'\n");
    let folder = jams.roots.global.join("bundle");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("bundle.jam"), "[interface]\noutcomes = ['ok']\n[[node]]\nid = 'local'\ngraph = 'step'\n").unwrap();
    std::fs::write(folder.join("step.jam"), "[interface]\noutcomes = ['ok']\n").unwrap();
    let loaded = jams.load("step").unwrap();
    let entry = loaded.instance_key(&loaded.root, &loaded.top().nodes[0]).unwrap();
    let local = loaded.instance_key(entry, &loaded.graph(entry).nodes[0]).unwrap();
    assert_eq!(loaded.graph(local).path, folder.join("step.jam"));
}

#[test]
fn depth_is_checked_even_when_child_was_already_loaded() {
    let mut jams = Jams::new();
    // Visit n3 directly before encountering it at depth 4, where n4 is too deep.
    jams.put("root", "[[node]]\nid = 'direct'\ngraph = 'n3'\n[[node]]\nid = 'deep'\ngraph = 'n1'\n");
    let nested = |next| format!("[interface]\noutcomes = ['ok']\n[[node]]\nid = 'next'\ngraph = '{next}'\n");
    jams.put("n1", &nested("n2"));
    jams.put("n2", &nested("n3"));
    let file = jams.put("n3", &nested("n4"));
    jams.put("n4", "[interface]\noutcomes = ['ok']\n");
    location(jams.load("root").unwrap_err(), &file, 5, "exceeds nesting depth 4");

    jams.roots.max_depth = 5;
    assert!(jams.load("root").is_ok());
    jams.roots.max_depth = 2;
    location(jams.load("root").unwrap_err(), &jams.roots.global.join("n1.toml"), 5, "exceeds nesting depth 2");
}

#[test]
fn unknown_instance_graph() {
    let jams = Jams::new();
    let file = jams.put("root", INSTANCE);
    location(jams.load("root").unwrap_err(), &file, 3, "unknown graph \"child\"");
}

#[test]
fn unknown_root_graph() {
    let jams = Jams::new();
    location(jams.load("missing").unwrap_err(), &jams.roots.global.join("missing.toml"), 0, "unknown graph \"missing\"");
}

#[test]
fn prompt_and_graph_are_mutually_exclusive() {
    parse_error(&format!("# comment\n{NODE}graph = 'child'\n"), 2, "exactly one of prompt or graph");
    parse_error("# comment\n[[node]]\nid = 'bare'\n", 2, "exactly one of prompt or graph");
}

#[test]
fn rtl_slice_and_soc_use_project_override() {
    let mut jams = Jams::new();
    jams.roots.agents = ["planner", "rtl", "reviewer"].map(str::to_owned).to_vec();
    let global_child = jams.put("rtl-slice", NODE);
    let project_child = jams.roots.project.as_ref().unwrap().join("rtl-slice.toml");
    std::fs::write(&project_child, r##"
name = "rtl-slice"
description = "Model, RTL and review for one hardware slice"
args = { slice = "required", spec = "optional" }
concurrency = 4

[interface]
args = { slice = "required", spec = "optional" }
outcomes = ["approve", "blocked"]
items = "list of files changed"

[[node]]
id = "plan"
agent = "planner"
prompt = "Break {{args.slice}} into work items. Post the contract to #main."
outcomes = ["ready", "blocked"]

[[node]]
id = "impl"
agent = "rtl"
for_each = "plan.items"
channel = "#impl"
prompt = "Implement {{item}}. Follow the contract on the board."
outcomes = ["done", "failed"]

[[node]]
id = "review"
agent = "reviewer"
after = ["impl"]
prompt = "Review the impl work against the contract."
outcomes = ["approve", "changes"]

[[edge]]
from = "plan"
on = "ready"
to = "impl"

[[edge]]
from = "review"
on = "changes"
to = "impl"
max_visits = 3
"##).unwrap();
    let soc = jams.put("soc", r##"
[[node]]
id = "plan"
prompt = "Write the spec."
outcomes = ["ready"]

[[node]]
id = "uart"
graph = "rtl-slice"
args = { slice = "uart", spec = "{{plan.summary}}" }
outcomes = ["approve", "blocked"]

[[node]]
id = "dma"
graph = "rtl-slice"
args = { slice = "dma" }

[[edge]]
from = "plan"
on = "ready"
to = "uart"
"##);
    std::fs::write(jams.dir.path().join("hidden.toml"), NODE).unwrap();
    assert_eq!(find("rtl-slice", &jams.roots), Some(project_child.clone()));
    assert_eq!(find("soc", &jams.roots), Some(soc.clone()));
    assert!(find("../../hidden", &jams.roots).is_none());
    let loaded = jams.load("soc").unwrap();
    assert_eq!(loaded.top().name, "soc");
    assert_eq!(loaded.top().path, soc);
    let child = loaded.graph(loaded.instance_key(&loaded.root, &loaded.top().nodes[1]).unwrap());
    assert_eq!(child.path, project_child);
    assert_ne!(child.path, global_child);
    assert_eq!(child.concurrency, Some(4));
    assert_eq!(child.nodes[1].for_each.as_deref(), Some("plan.items"));
    assert_eq!(child.edges[1].max_visits, Some(3));
    assert_eq!(loaded.top().nodes[2].outcomes, ["approve", "blocked"]);
    let source = std::fs::read_to_string(&soc).unwrap();
    let raw = parse(&soc, &source).unwrap();
    for graph in [child, loaded.top(), &raw] {
        assert_eq!(parse(&graph.path, &to_toml(graph)).unwrap(), *graph);
    }
    let inline = load_source(&source, &jams.roots, BTreeMap::new()).unwrap();
    assert_eq!(inline.graph(inline.instance_key(&inline.root, &inline.top().nodes[1]).unwrap()), child);
    assert_eq!(inline.top().nodes, loaded.top().nodes);
}

#[test]
fn invocation_handles_bare_and_quoted_words() {
    assert_eq!(parse_invocation("jammin"), None);
    assert_eq!(parse_invocation(" jammin \n"), None);
    assert_eq!(parse_invocation("jammination rtl"), None);
    assert_eq!(parse_invocation("jammin rtl"), Some(("rtl".into(), BTreeMap::new())));
    let command = r#"  jammin "rtl slice" slice=uart spec="a b" test='c=d' empty="" mix='a b'c escaped=a\ b quote="a\"b"  "#;
    let (name, args) = parse_invocation(command).unwrap();
    assert_eq!(name, "rtl slice");
    assert_eq!(args, BTreeMap::from([
        ("slice".into(), "uart".into()), ("spec".into(), "a b".into()), ("test".into(), "c=d".into()),
        ("empty".into(), "".into()), ("mix".into(), "a bc".into()), ("escaped".into(), "a b".into()),
        ("quote".into(), "a\"b".into()),
    ]));
    assert_eq!(parse_invocation("jammin rtl k=\"unterminated"), None);
    assert_eq!(parse_invocation("jammin rtl positional"), None);
    assert_eq!(parse_invocation("jammin rtl =value"), None);
}

#[test]
fn source_diagnostics_point_at_session_lines() {
    let roots = Roots::default();
    let file = Path::new("session graph");
    location(load_source(&format!("{NODE}agent = 'ghost'"), &roots, BTreeMap::new()).unwrap_err(), file, 5, "unknown agent");
    location(load_source(INSTANCE, &roots, BTreeMap::new()).unwrap_err(), file, 3, "unknown graph");
    location(load_source(&format!("{NODE}after = ['ghost']"), &roots, BTreeMap::new()).unwrap_err(), file, 5, "unknown node");
}

#[test]
fn layout_ranks_a_diamond_and_ignores_indirect_back_edge() {
    let graph = parse(Path::new("diamond.toml"), &format!("{NODE}{}", r#"
[[node]]
id = "c"
prompt = ""
after = ["a"]
[[node]]
id = "b"
prompt = ""
[[node]]
id = "d"
prompt = ""
outcomes = ["retry"]
after = ["b", "c"]
[[edge]]
from = "d"
on = "retry"
to = "a"
max_visits = 1
[[edge]]
from = "a"
on = "ok"
to = "b"
max_visits = 1
"#)).unwrap();
    assert_eq!(layout(&graph), BTreeMap::from([
        ("a".into(), (0., 0.)), ("c".into(), (1., 0.)), ("b".into(), (1., 1.)), ("d".into(), (2., 0.)),
    ]));
}

#[test]
fn program_toml_round_trips_both_command_forms() {
    let text = r#"
args = { crate = "required" }
[[node]]
id = "checks"
run = ["cargo", "test", "-p", "{{args.crate}}"]
outcomes = ["pass", "fail"]
exit = { "0" = "pass", "*" = "fail" }
timeout_ms = 30000
[[node]]
id = "report"
after = ["checks"]
run = "printf '%s' \"$JAM_OUT_CHECKS_SUMMARY\""
"#;
    let path = Path::new("checks.toml");
    let graph = parse(path, text).unwrap();
    assert_eq!(parse(path, &to_toml(&graph)).unwrap(), graph);
}

#[test]
fn program_checks_flag_the_offending_toml_line() {
    parse_error("[[node]]\nid = 'test'\nrun = 'echo {{args.secret}}'", 3, "shell commands cannot use templates");
    parse_error("[[node]]\nid = 'test'\nrun = []", 3, "non-empty program");
    parse_error("[[node]]\nid = 'test'\nrun = ['echo', '{{args.unknown}}']", 3, "unknown argument");
    parse_error("[[node]]\nid = 'test'\nrun = ['true']\nagent = 'worker'", 4, "agent cannot be used with run");
    parse_error("[[node]]\nid = 'test'\nrun = ['true']\noutcomes = ['pass']\n[node.exit]\nunknown = 'pass'", 6, "invalid exit code");
    parse_error("[[node]]\nid = 'test'\nrun = ['true']\noutcomes = ['pass']\n[node.exit]\n'*' = 'oops'", 6, "unknown outcome");
}

#[test]
fn diagnostics_identify_the_offending_node_and_edge() {
    let path = Path::new("graph.toml");
    let errors = parse(path, &format!("{NODE}after = ['missing']\n[[edge]]\nfrom = 'a'\non = 'bad'\nto = 'a'\nmax_visits = 1")).unwrap_err();
    assert!(errors.iter().any(|e| e.line == 5 && e.node.as_deref() == Some("a")));
    assert!(errors.iter().any(|e| e.line == 8 && e.edge == Some(("a".into(), "bad".into(), "a".into()))));
    let errors = parse(path, &format!("{NODE}[[edge]]\nfrom = 'a'\non = 'ok'\nto = 'a'")).unwrap_err();
    assert_eq!(errors[0].edge, Some(("a".into(), "ok".into(), "a".into())));

    let jams = Jams::new();
    jams.put("child", CHILD);
    jams.put("parent", &format!("{INSTANCE}{NODE}[[edge]]\nfrom = 'instance'\non = 'bad'\nto = 'a'"));
    let errors = jams.load("parent").unwrap_err();
    assert!(errors.iter().any(|e| e.message.contains("not bound") && e.node.as_deref() == Some("instance")));
    assert!(errors.iter().any(|e| e.edge == Some(("instance".into(), "bad".into(), "a".into()))));
}

#[test]
fn configs_are_sorted_by_file_stem_and_project_shadows_global() {
    let jams = Jams::new();
    jams.put("zed", "description = 'Global Z'");
    jams.put("alpha", "description = 'Global A'");
    let path = jams.roots.project.as_ref().unwrap().join("alpha.toml");
    std::fs::write(&path, "name = 'Human name'\ndescription = 'Project A'").unwrap();
    std::fs::write(path.with_extension("txt"), "").unwrap();
    assert_eq!(list_configs(&jams.roots), [
        ConfigInfo { name: "alpha".into(), description: "Project A".into(), path, global: false },
        ConfigInfo { name: "zed".into(), description: "Global Z".into(), path: jams.roots.global.join("zed.toml"), global: true },
    ]);
}

#[test]
fn extra_graph_directories_shadow_each_other_and_the_global_folder_in_order() {
    let mut jams = Jams::new();
    jams.put("build", NODE);
    jams.put("global-only", NODE);
    for name in ["first", "second"] {
        let dir = jams.dir.path().join(name);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("build.toml"), format!("description = '{name}'\n{NODE}")).unwrap();
        jams.roots.extra.push(dir);
    }
    std::fs::write(jams.roots.extra[1].join("second-only.toml"), NODE).unwrap();
    let listed = list_configs(&jams.roots);
    assert_eq!(listed.iter().map(|entry| entry.name.as_str()).collect::<Vec<_>>(), ["build", "global-only", "second-only"]);
    assert_eq!(listed[0].path, jams.roots.extra[0].join("build.toml"));
    assert_eq!(jams.load("build").unwrap().top().description, "first");
    jams.roots.extra.reverse();
    assert_eq!(jams.load("build").unwrap().top().description, "second");
}

#[test]
fn consent_targets_only_new_or_changed_literal_commands() {
    let path = Path::new("example.toml");
    let old = parse(path, r#"
[[node]]
id = "same"
run = ["check", "two words"]
[[node]]
id = "changed"
run = "check two words"
"#).unwrap();
    let new = parse(path, r#"
args = { mode = "optional" }
[[node]]
id = "same"
run = ["check", "two words"]
timeout_ms = 10
[[node]]
id = "changed"
run = ["check", "two words"]
[[node]]
id = "dynamic"
run = ["check", "{{args.mode}}"]
[[node]]
id = "new"
run = "check literal"
"#).unwrap();
    let selected: Vec<_> = changed_literal_programs(Some(&old), &new)
        .map(|program| (program.argv.as_deref(), program.shell.as_deref())).collect();
    let argv = ["check".to_owned(), "two words".to_owned()];
    assert_eq!(selected, [(Some(argv.as_slice()), None), (None, Some("check literal"))]);
    assert_eq!(changed_literal_programs(None, &new).count(), 3);
}

#[test]
fn jam_folders_load_before_toml_and_resolve_sibling_graphs_first() {
    let jams = Jams::new();
    let folder = jams.roots.global.join("ci");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("ci.jam"), format!("description = 'folder'\n{INSTANCE}args = {{ x = '1' }}\n")).unwrap();
    std::fs::write(folder.join("child.jam"), format!("{CHILD}{NODE}")).unwrap();
    // Same names outside the folder lose: the `.toml` to the folder, the global child to the sibling.
    jams.put("ci", &format!("description = 'flat'\n{NODE}"));
    jams.put("child", "[interface]\noutcomes = ['other']\n");
    let loaded = jams.load("ci").unwrap();
    assert_eq!(loaded.top().path, folder.join("ci.jam"));
    assert_eq!(loaded.top().folder(), Some(folder.as_path()));
    assert_eq!(loaded.graph(loaded.instance_key(&loaded.root, &loaded.top().nodes[0]).unwrap()).path, folder.join("child.jam"));
    let listed = list_configs(&jams.roots);
    let ci: Vec<_> = listed.iter().filter(|config| config.name == "ci").collect();
    assert_eq!(ci.len(), 1);
    assert_eq!((ci[0].path.as_path(), ci[0].description.as_str()), (folder.join("ci.jam").as_path(), "folder"));
    // A sibling `.jam` is not a top-level config, and a `.toml` jam has no folder.
    assert!(!listed.iter().any(|config| config.path == folder.join("child.jam")));
    assert_eq!(jams.load("child").unwrap().top().folder(), None);
}

#[test]
fn node_descriptions_round_trip_and_edit_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("ci.toml");
    let source = "# keep this comment\n[[node]]\nid = 'a'\nprompt = 'run'  # and this one\noutcomes = ['ok']\n\n[[node]]\nid = 'b'\ndescription = 'old'\nrun = 'true'\noutcomes = ['ok']\n";
    std::fs::write(&file, source).unwrap();
    let graph = parse(&file, source).unwrap();
    assert_eq!((graph.nodes[0].description.as_deref(), graph.nodes[1].description.as_deref()), (None, Some("old")));
    assert_eq!(parse(&file, &to_toml(&graph)).unwrap(), graph);

    set_description(&file, "a", "Plans the fix.\nRead-only.").unwrap();
    set_description(&file, "b", "  ").unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("# keep this comment") && text.contains("# and this one"), "{text}");
    let graph = parse(&file, &text).unwrap();
    assert_eq!(graph.nodes[0].description.as_deref(), Some("Plans the fix.\nRead-only."));
    assert_eq!(graph.nodes[1].description, None);
    assert!(set_description(&file, "ghost", "x").unwrap_err().contains("no node \"ghost\""));

    assert_eq!(layout_path(&file), dir.path().join("ci.layout.json"));
    assert_eq!(layout_path(&dir.path().join("ci/ci.jam")), dir.path().join("ci/layout.json"));
}
