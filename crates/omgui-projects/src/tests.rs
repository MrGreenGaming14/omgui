use crate::context::{Candidate, rank_and_pack};
use crate::digest::{Digest, build_prompt, digest_of, digest_state, parse_answer};
use crate::*;
use omgui_bus::{Authorize, JournalOptions, NodeKey, SessionId, SessionWriter, Store};
use omgui_session::library::Library;
use omgui_contracts_base::tools::{CallCtx, call};
use omgui_core::{Dom, Draft, ElementKind as K, NodeId, PatchSink, Value, attr};
use crate::model::{DigestContent, DigestState, PinnedFile, ProjectSettings};
use omgui_util::error::{Errc, Result};
use serde_json::{Value as Json, json};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

struct AllowAll;
impl Authorize for AllowAll {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> { Ok(()) }
}

struct Env {
    _dir: tempfile::TempDir,
    library: Arc<Library>,
    service: ProjectService,
    outcomes: tokio::sync::mpsc::UnboundedReceiver<RebuildOutcome>,
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("sessions"), JournalOptions::default()).unwrap();
    let library = Arc::new(Library::new(store, NodeKey([1; 32]), Arc::new(AllowAll)));
    let calls = Arc::new(AtomicUsize::new(0));
    let summarizers: Summarizers = Arc::new(move |model: Option<&str>| {
        let (calls, fail) = (calls.clone(), model == Some("broken"));
        let summarize: omgui_contracts_base::Summarize = Arc::new(move |_: String, _: String| -> Pin<Box<dyn Future<Output = Result<String>> + Send>> {
            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
            let answer = format!(r#"{{"summary":"digest {n}","decisions":[],"files":[],"open_items":[],"pointers":["T1"]}}"#);
            Box::pin(async move { if fail { omgui_util::error::fail(Errc::Closed, "model unavailable") } else { Ok(answer) } })
        });
        (summarize, model.map(str::to_owned))
    });
    let sessions = LiveSessions::new(library.clone());
    let (service, outcomes) = ProjectService::start(sessions, FileSettingsStore::new(dir.path().join("projects")), summarizers);
    Env { _dir: dir, library, service, outcomes }
}

fn open(env: &Env, id: &str, project: Option<&str>, cwd: &str, at: i64) -> Arc<SessionWriter> {
    let writer = env.library.create(id).unwrap().writer;
    let mut attrs = vec![(attr::ID, Value::from(id)), (attr::HARNESS, "omp".into()), (attr::NODE, "node".into()), (attr::CREATED, at.into()), (attr::CWD, cwd.into())];
    attrs.extend(project.map(|project| (attr::PROJECT, Value::from(project))));
    writer.commit_at(Draft::insert(NodeId::DOCUMENT, K::Session, attrs, ""), at).unwrap();
    writer
}

fn add(w: &SessionWriter, parent: Option<NodeId>, kind: K, attrs: Vec<(&str, Value)>, text: &str) -> NodeId {
    let parent = parent.unwrap_or_else(|| w.with_dom(|d| d.root().unwrap().id));
    w.commit_at(Draft::insert(parent, kind, attrs, text), 0).unwrap().node
}

fn turn(w: &SessionWriter, user: &str, assistant: &str, ended: i64) -> NodeId {
    let turn = add(w, None, K::Turn, vec![(attr::STATUS, "done".into()), (attr::ENDED, ended.into())], "");
    add(w, Some(turn), K::Message, vec![(attr::ROLE, "user".into())], user);
    add(w, Some(turn), K::Message, vec![(attr::ROLE, "assistant".into())], assistant);
    turn
}

fn digest(w: &SessionWriter, summary: &str) {
    let dom = w.with_dom(Dom::clone);
    let content = DigestContent { summary: summary.into(), ..Default::default() };
    crate::digest::write_drafts(&dom, &content, dom.seq(), None, 0).into_iter().for_each(|d| {
        w.commit_at(d, 0).unwrap();
    });
}

async fn tool(env: &Env, caller: &str, name: &str, args: Json) -> Result<String> {
    Ok(call(&env.service.tools(), CallCtx { session_id: caller.into(), ..Default::default() }, name, args).await?.joined_text())
}

#[tokio::test]
async fn digest_open_items_follow_surviving_todo_versions() {
    let env = env();
    let writer = open(&env, "tasks", None, "/work", 0);
    let a = turn(&writer, "A", "Ready", 1);
    add(&writer, Some(a), K::Todo, vec![(attr::ID, "1".into()), (attr::TODO_SERIES, "work".into())], "original");
    add(&writer, Some(a), K::Todo, vec![(attr::ID, "1".into())], "independent");
    add(&writer, Some(a), K::Todo, vec![], "anonymous");
    add(&writer, Some(a), K::Decision, vec![(attr::KIND, "question".into()), (attr::STATUS, "waiting".into())], "which?");
    let open_items = || writer.with_dom(|dom| build_prompt(dom).unwrap().text.lines()
        .filter(|line| line.starts_with("- ")).map(str::to_owned).collect::<Vec<_>>());
    let initial = open_items();
    assert_eq!(initial, ["- todo: original", "- todo: independent", "- todo: anonymous", "- waiting for an answer: which?"]);
    let b = turn(&writer, "B", "Working", 2);
    add(&writer, Some(b), K::Todo, vec![(attr::ID, "1".into()), (attr::TODO_SERIES, "work".into()),
        (attr::STATE, "in_progress".into())], "renamed");
    let current = open_items();
    assert_eq!(current, ["- todo: independent", "- todo: anonymous", "- todo: renamed", "- waiting for an answer: which?"]);
    let c = turn(&writer, "C", "List again", 3);
    let repeated = add(&writer, Some(c), K::Todo, vec![(attr::ID, "1".into()), (attr::TODO_SERIES, "work".into()),
        (attr::STATE, "blocked".into())], "renamed");
    assert_eq!(open_items(), current);
    for state in ["done", "cancelled"] {
        writer.commit(Draft::set(repeated, attr::STATE, state)).unwrap();
        assert_eq!(open_items(), ["- todo: independent", "- todo: anonymous", "- waiting for an answer: which?"]);
    }
    writer.commit(Draft::remove(c)).unwrap();
    assert_eq!(open_items(), current);
    writer.commit(Draft::remove(b)).unwrap();
    assert_eq!(open_items(), initial);
}

#[tokio::test]
async fn project_tools_only_search_filter_and_render_shared_fields() {
    let env = env();
    open(&env, "reader", Some("same"), "/work", 1);
    let writer = open(&env, "owner", Some("same"), "/private-worktree", 2);
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    writer.commit(Draft::set(root, attr::PENDING_REWIND, "private-recovery")).unwrap();
    let turn = turn(&writer, "describe [Image #1]", "ok", 3);
    let msg = writer.with_dom(|dom| dom.children(turn).next().unwrap().id);
    writer.commit(Draft::set(msg, attr::EDITOR_FILES, "/private-image.png")).unwrap();
    add(&writer, Some(turn), K::Ext, vec![(attr::HARNESS, "opencode".into()), (attr::TYPE, "part".into())],
        r#"{"type":"file","url":"file:///private-legacy","filename":"private-legacy"}"#);
    let rendered = tool(&env, "reader", PROJECT_READ, json!({"session": "owner"})).await.unwrap();
    assert!(rendered.contains("[Image #1]"));
    assert!(!rendered.contains("private-") && !rendered.contains(attr::EDITOR_FILES) && !rendered.contains(attr::PENDING_REWIND));
    for args in [
        json!({"query": "private-"}), json!({"element":"session", "query":"private-image"}),
        json!({"attributes":{(attr::EDITOR_FILES):null}}), json!({"attributes":{(attr::PENDING_REWIND):"private"}}),
    ] {
        let result = tool(&env, "reader", PROJECT_SEARCH, args).await.unwrap();
        assert_eq!(serde_json::from_str::<Json>(&result).unwrap()["total"], 0);
    }
}

#[tokio::test]
async fn project_search_maps_expanding_case_folds_and_keeps_session_order() {
    let env = env();
    open(&env, "reader", Some("p"), "/work", 1);
    for (id, at) in [("z", 2), ("a", 2), ("latest", 3)] {
        let writer = open(&env, id, Some("p"), "/work", at);
        turn(&writer, &format!("{}İstanbul café{}", "界".repeat(40), "界".repeat(60)), "done", 4);
    }
    env.library.close("latest").unwrap();
    let result = tool(&env, "reader", PROJECT_SEARCH, json!({"query":"CAFÉ", "limit":2})).await.unwrap();
    let page: Json = serde_json::from_str(&result).unwrap();
    assert_eq!(page["total"], 3);
    assert_eq!(page["hits"][0]["session"], "latest");
    assert_eq!(page["hits"][1]["session"], "a");
    assert_eq!(page["hits"][0]["snippet"], format!("…{}İstanbul café{}…", "界".repeat(17), "界".repeat(40)));
}

#[tokio::test]
async fn tools_search_and_read_the_callers_project() {
    let env = env();
    let a = open(&env, "a", Some("omgui"), "/w", 100);
    let t = turn(&a, "Set up the Iroh endpoint", "Bound it to port 31415.", 110);
    let call_id = add(&a, Some(t), K::Call, vec![(attr::TOOL, "bash".into())], "");
    let input = add(&a, Some(call_id), K::Input, vec![], "cargo test -p net # café");
    let result = add(&a, Some(call_id), K::Result, vec![], "ok: 12 passed");
    add(&a, None, K::Todo, vec![(attr::STATE, "pending".into())], "write docs");
    let b = open(&env, "b", Some("omgui"), "/w", 200);
    let theme = turn(&b, "Theme the sidebar", "Dark tokens done.", 210);
    digest(&b, "Themed the sidebar with dark tokens.");
    let c = open(&env, "c", Some("web"), "/w", 300);
    turn(&c, "Set up the Iroh endpoint", "no", 310);
    let _z = open(&env, "z", Some("omgui"), "/w", 400);

    let cases: &[(&str, Json, &[(&str, &str)])] = &[
        ("z", json!({"query": "IROH endpoint"}), &[("a", "message")]),
        ("z", json!({"query": "port endpoint"}), &[]),
        ("z", json!({"query": "31415 bound", "mode": "all_words"}), &[("a", "message")]),
        ("z", json!({"query": "12 passed", "element": "call"}), &[("a", "call")]),
        ("z", json!({"element": "todo"}), &[("a", "todo")]),
        ("z", json!({"attributes": {"tool": "BA"}}), &[("a", "call")]),
        ("z", json!({"query": "dark tokens", "element": "digest"}), &[("b", "digest")]),
        ("b", json!({"query": "dark tokens"}), &[]),
        ("b", json!({"query": "dark tokens", "sessions": ["b"]}), &[("b", "message"), ("b", "digest")]),
    ];
    for (caller, args, want) in cases {
        let page: Json = serde_json::from_str(&tool(&env, caller, PROJECT_SEARCH, args.clone()).await.unwrap()).unwrap();
        let got: Vec<(&str, &str)> = page["hits"].as_array().unwrap().iter().map(|h| (h["session"].as_str().unwrap(), h["element"].as_str().unwrap())).collect();
        assert_eq!(&got, want, "{args}");
    }
    let read = tool(&env, "z", PROJECT_READ, json!({"session": "a", "node": t.0})).await.unwrap();
    assert!(read.contains("Iroh endpoint"), "{read}");
    for (name, args) in [
        (PROJECT_SEARCH, json!({"query": "  "})),
        (PROJECT_SEARCH, json!({"element": "not-an-element"})),
        (PROJECT_SEARCH, json!({"unexpected": true})),
        (PROJECT_READ, json!({"node": 1})),
        (PROJECT_READ, json!({"session": "a", "node": "wrong"})),
    ] {
        assert_eq!(tool(&env, "z", name, args.clone()).await.unwrap_err().code, Errc::InvalidArgument, "{name}: {args}");
    }
    for args in [json!({"session": "c"}), json!({"session": "missing"}), json!({"session": "a", "node": 9_999})] {
        assert_eq!(tool(&env, "z", PROJECT_READ, args.clone()).await.unwrap_err().code, Errc::NotFound, "{args}");
    }

    let messages = |w: &SessionWriter, turn| w.with_dom(|dom| {
        let mut messages = dom.children_of_kind(turn, K::Message);
        [messages.next().unwrap().id.0, messages.next().unwrap().id.0]
    });
    let [a_user, a_assistant] = messages(&a, t);
    let [b_user, b_assistant] = messages(&b, theme);
    let expected = [("b", b_user), ("b", b_assistant), ("a", a_user), ("a", a_assistant)];
    let mut cursor = Json::Null;
    for (want, more) in [(&expected[..3], true), (&expected[3..], false)] {
        let page: Json = serde_json::from_str(&tool(&env, "z", PROJECT_SEARCH, json!({"element": "message", "limit": 3, "cursor": cursor})).await.unwrap()).unwrap();
        let hits: Vec<_> = page["hits"].as_array().unwrap().iter()
            .map(|hit| (hit["session"].as_str().unwrap(), hit["node"].as_u64().unwrap())).collect();
        assert_eq!(page["total"], 4);
        assert_eq!(hits.as_slice(), want);
        cursor = page["next_cursor"].clone();
        if more { assert!(cursor.is_string()); } else { assert!(cursor.is_null()); }
    }

    let pages = [
        format!("call #{call_id} tool=bash\n  input #{input}\n"),
        "    cargo test -p net # café\n".into(),
        format!("  result #{result}\n    ok: 12 passed\n"),
    ];
    let total: usize = pages.iter().map(String::len).sum();
    let max_bytes = pages.iter().map(String::len).max().unwrap() + 1;
    let mut offset = 0;
    for expected in pages {
        let out = tool(&env, "z", PROJECT_READ, json!({"session": "a", "node": call_id.0, "offset": offset, "max_bytes": max_bytes})).await.unwrap();
        let (head, rest) = out.split_once('\n').unwrap();
        let end = offset + expected.len();
        assert_eq!(head, format!("session a node {call_id} (bytes {offset}..{end} of {total})"));
        let (text, next) = match rest.split_once("\n[more: call project_read with offset=") {
            Some((text, more)) => (text, Some(more.strip_suffix("]\n").unwrap().parse::<usize>().unwrap())),
            None => (rest, None),
        };
        assert_eq!(text, expected);
        assert_eq!(next, (end < total).then_some(end));
        offset = next.unwrap_or(end);
    }
}

fn candidate(session: &str, summary: &str, last_active: i64) -> Candidate {
    let content = DigestContent { summary: summary.to_owned(), ..Default::default() };
    Candidate { session: session.into(), title: None, digest: Digest { content, stale: false, model: None }, last_active }
}

#[test]
fn ranking_mixes_relevance_and_recency_within_the_budget() {
    let day = 24 * 3600 * 1000;
    let order = |pool: Vec<Candidate>, query: &str, now: i64, budget: usize| rank_and_pack(pool, query, now, budget).into_iter().map(|(s, _)| s).collect::<Vec<_>>();
    let pool = || vec![candidate("old", "Configured the iroh relay and iroh endpoint", 0), candidate("new", "Styled buttons", 10 * day)];
    assert_eq!(order(pool(), "iroh", 10 * day, 10_000), ["old", "new"]);
    assert_eq!(order(pool(), "", 10 * day, 10_000), ["new", "old"]);
    assert!(order(pool(), "iroh", 10 * day, 1).is_empty());
    let terms = vec![candidate("unrelated", "unrelated", 0), candidate("once", "common", 0), candidate("twice", "common common", 0), candidate("both", "common rare", 0)];
    assert_eq!(order(terms, "common rare", 0, usize::MAX), ["both", "twice", "once", "unrelated"]);
}

#[tokio::test(start_paused = true)]
async fn digests_rebuild_once_per_burst_and_failures_flag_them_stale() {
    let mut env = env();
    let s = open(&env, "s", Some("omgui"), "/w", 1);
    let dom = || s.with_dom(Dom::clone);
    assert_eq!(digest_state(&dom()), DigestState::Missing);
    env.service.notify("s");
    assert_eq!(env.outcomes.recv().await, Some(RebuildOutcome::Skipped { session: "s".into() }));

    let t1 = turn(&s, "Fix the build", "Done.", 2);
    let model = |name: &str| ProjectSettings { digest_model: Some(name.into()), ..ProjectSettings::default() };
    env.service.save_settings("omgui", model("fast")).unwrap();
    (0..3).for_each(|_| assert!(env.service.notify("s")));
    assert!(matches!(env.outcomes.recv().await, Some(RebuildOutcome::Rebuilt { .. })));
    let digest = digest_of(&dom()).unwrap();
    assert_eq!((digest.content.summary.as_str(), digest.content.pointers, digest.model.as_deref()), ("digest 1", vec![t1], Some("fast")));
    assert_eq!(digest_state(&dom()), DigestState::Fresh);

    turn(&s, "More", "Sure.", 3);
    assert_eq!(digest_state(&dom()), DigestState::Stale);
    env.service.save_settings("omgui", model("broken")).unwrap();
    env.service.notify("s");
    assert!(matches!(env.outcomes.recv().await, Some(RebuildOutcome::Failed { .. })));
    assert_eq!((digest_of(&dom()).unwrap().content.summary.as_str(), digest_state(&dom())), ("digest 1", DigestState::Stale));

    assert!(env.service.set_excluded("s", true).unwrap());
    env.service.notify("s");
    assert_eq!(env.outcomes.recv().await, Some(RebuildOutcome::Skipped { session: "s".into() }));

    let prompt = build_prompt(&dom()).unwrap();
    assert!(prompt.text.contains("### T2"));
    let answer = |summary: &str, pointers: &str| format!(r#"x {{"summary":"{summary}","decisions":[" d "],"files":[],"open_items":[],"pointers":[{pointers}]}} y"#);
    let ok = parse_answer(&answer("did it", r#""T1","t1""#), &prompt).unwrap();
    assert_eq!((ok.pointers, ok.decisions), (vec![t1], vec!["d".to_owned()]));
    for bad in [answer("", ""), answer("s", r#""T3""#), answer("s", r#""X1""#), "no json".into()] {
        assert_eq!(parse_answer(&bad, &prompt).unwrap_err().code, Errc::Parse, "{bad}");
    }
}

#[tokio::test]
async fn projects_are_listed_created_moved_and_deleted_with_their_folders_links_and_notes() {
    let env = env();
    let svc = &env.service;
    let root = tempfile::tempdir().unwrap();
    let dir = |name: &str| (root.path().join(name), std::fs::create_dir_all(root.path().join(name)).unwrap()).0;
    let (home, api, web, moved) = (dir("home"), dir("api"), dir("web"), dir("moved"));
    let in_folder = |folder: &std::path::Path| ProjectSettings { folder: Some(folder.to_path_buf()), ..ProjectSettings::default() };
    let rows = || svc.projects().unwrap().into_iter().map(|p| format!("{} {} {}", p.name, p.sessions, p.cwd.unwrap_or_default())).collect::<Vec<_>>();
    let linked = |folder: &std::path::Path| -> Vec<std::path::PathBuf> {
        let mut links: Vec<_> = std::fs::read_dir(folder.join(LINKS_DIR)).into_iter().flatten().filter_map(|e| std::fs::read_link(e.unwrap().path()).ok()).collect();
        links.sort();
        links
    };
    assert_eq!(svc.create("  ", &ProjectSettings::default()).unwrap_err().code, Errc::InvalidArgument);
    svc.create(" launch ", &in_folder(&home)).unwrap();
    assert_eq!(svc.create("launch", &ProjectSettings::default()).unwrap_err().code, Errc::AlreadyExists);
    svc.create("my/proj", &ProjectSettings::default()).unwrap();
    for (name, size) in [("notes.txt", 1), ("bad%zz.json", 2), ("my%2fproj.json", 2)] {
        std::fs::write(env._dir.path().join("projects").join(name), &"{}"[..size]).unwrap();
    }
    let _a = open(&env, "a", Some("launch"), api.to_str().unwrap(), 10);
    let _b = open(&env, "b", Some("launch"), web.to_str().unwrap(), 20);
    let _c = open(&env, "c", Some("launch"), home.to_str().unwrap(), 30);
    let _d = open(&env, "d", Some("docs"), "/u/docs", 40);
    let _e = open(&env, "e", None, "/u/stray", 50);
    assert_eq!(rows(), ["docs 1 /u/docs".to_owned(), format!("launch 3 {}", home.display()), "my/proj 0 ".to_owned()]);
    #[cfg(unix)]
    assert_eq!(linked(&home), [api.clone(), web.clone()]);
    svc.move_session("b", Some("  ")).unwrap();
    assert_eq!(svc.move_session("nope", Some("x")).unwrap_err().code, Errc::NotFound);
    svc.projects().unwrap();
    #[cfg(unix)]
    assert_eq!(linked(&home), [api.clone()], "a session leaving takes its link");

    svc.set_folder("launch", moved.clone()).unwrap();
    svc.projects().unwrap();
    assert!(!home.join(LINKS_DIR).exists(), "the old folder's links are removed");
    #[cfg(unix)]
    assert_eq!(linked(&moved), [api, home], "the old folder is now a session directory like any");
    let temp = std::env::temp_dir();
    let isolated = svc.set_folder("my/proj", temp.clone()).unwrap();
    assert!(isolated.parent() == Some(temp.as_path()) && isolated.is_dir());
    std::fs::remove_dir(isolated).unwrap();

    assert_eq!(svc.delete("launch").unwrap(), 2);
    assert!(!moved.join(LINKS_DIR).exists());
    let rows = rows();
    assert!(rows.len() == 2 && rows[0] == "docs 1 /u/docs" && rows[1].starts_with("my/proj 0 "), "{rows:?}");
    assert!(LiveSessions::new(env.library.clone()).load("a").unwrap().is_some(), "sessions are kept");

    let sessions = LiveSessions::new(env.library.clone());
    let settings = FileSettingsStore::in_data_dir(env._dir.path());
    let context = || project_context(&sessions, &settings, "docs", None, "").unwrap();
    let seen = svc.load_notes("docs").unwrap().1.unwrap().file;
    let stale_settings = svc.overview("docs").unwrap().settings;
    let saved = svc.save_notes("docs", None, Some(("- try iroh relays\r\n".into(), seen.clone()))).unwrap().unwrap().file;
    assert!(!context().unwrap_or_default().contains("iroh"));
    svc.save_notes("docs", Some(true), None).unwrap();
    svc.save_settings("docs", ProjectSettings { instructions: "Use rustls.".into(), ..stale_settings }).unwrap();
    assert!(context().unwrap().contains("## Project notes\n\nThe user's own notes for this project.\n\n- try iroh relays\n"));
    assert_eq!(svc.save_notes("docs", None, Some(("stale".into(), seen))).unwrap_err().code, Errc::Conflict);
    let notes = env._dir.path().join("projects/docs.ideas.md");
    assert_eq!(std::fs::read(&notes).unwrap(), b"- try iroh relays\r\n");
    std::fs::write(&notes, [0xff, 0xfe]).unwrap();
    assert_eq!(svc.save_notes("docs", None, Some(("x".into(), saved))).unwrap_err().code, Errc::Conflict);
    assert!(svc.load_notes("docs").unwrap().1.is_err_and(|e| e.contains("docs.ideas.md")));
    assert_eq!(svc.overview("docs").unwrap().sessions.len(), 1);
    assert!(context().unwrap().contains("Use rustls."), "unreadable notes are left out");
}

#[tokio::test]
async fn warm_project_queries_leave_unrelated_histories_out_of_the_snapshot_cache() {
    let env = env();
    let svc = &env.service;
    for (id, created) in [("a", 10), ("b", 20)] {
        let writer = open(&env, id, Some(" chosen "), id, created);
        turn(&writer, "question", "answer", 30);
        env.library.close(id).unwrap();
    }
    let selected = env.library.load("a").unwrap();
    for n in 0..12 {
        let id = format!("other-{n}");
        let writer = open(&env, &id, Some("other"), "/other", 1);
        turn(&writer, "unrelated", "history", 2);
        env.library.close(&id).unwrap();
    }
    let rows = svc.projects().unwrap();
    assert_eq!(rows[0].cwd.as_deref(), Some("b"), "saved id order breaks activity ties");
    assert_eq!(rows[1].sessions, 12);
    for _ in 0..2 {
        let overview = svc.overview("chosen").unwrap();
        assert_eq!(overview.cwd.as_deref(), Some("a"), "overview uses creation order for ties");
        assert_eq!(overview.sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert!(Arc::ptr_eq(&selected, &env.library.load("a").unwrap()));
    }
    let path = env.library.store().root().join("b/journal.loaj");
    let original = std::fs::read(&path).unwrap();
    std::fs::write(&path, b"corrupt").unwrap();
    assert_eq!(svc.overview("chosen").unwrap().sessions.len(), 1);
    std::fs::write(path, original).unwrap();
    assert_eq!(svc.overview("chosen").unwrap().sessions.len(), 2);
    svc.move_session("b", None).unwrap();
    assert_eq!(svc.overview("chosen").unwrap().sessions.len(), 1);
    env.library.delete("a").unwrap();
    assert!(svc.overview("chosen").unwrap().sessions.is_empty());
}

#[tokio::test]
async fn native_sessions_ignore_copied_journals_without_a_project() {
    let env = env();
    let writer = open(&env, "z", None, "/work", 10);
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    writer.commit(Draft::set(root, attr::NATIVE_ID, "imported")).unwrap();
    env.library.close("z").unwrap();
    let store = env.library.store().root();
    std::fs::create_dir(store.join("backup")).unwrap();
    std::fs::copy(store.join("z/journal.loaj"), store.join("backup/journal.loaj")).unwrap();

    let sessions = LiveSessions::new(env.library.clone());
    for _ in 0..2 {
        assert_eq!(sessions.native_sessions("omp").await.unwrap()["imported"], "z");
    }
    env.library.delete("z").unwrap();
    assert!(sessions.native_sessions("omp").await.unwrap().is_empty());
}

#[tokio::test]
async fn warm_project_queries_follow_live_and_closing_edits_without_turn_end() {
    let env = env();
    let writer = open(&env, "s", None, "/before", 10);
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    writer.commit(Draft::set(root, attr::NATIVE_ID, "imported")).unwrap();
    env.library.close("s").unwrap();
    assert!(env.service.projects().unwrap().is_empty());
    let sessions = LiveSessions::new(env.library.clone());
    assert_eq!(sessions.native_sessions("omp").await.unwrap()["imported"], "s");

    let writer = env.library.open("s").unwrap().writer;
    writer.commit(Draft::set(root, attr::PROJECT, "one")).unwrap();
    assert_eq!(env.service.projects().unwrap()[0].last_active, 10);
    let turn = add(&writer, None, K::Turn, vec![(attr::STARTED, 50_i64.into())], "");
    assert_eq!(env.service.projects().unwrap()[0].last_active, 50);
    writer.commit(Draft::set(turn, attr::STARTED, 25_i64)).unwrap();
    writer.commit(Draft::set(root, attr::CWD, "/after")).unwrap();
    writer.commit(Draft::set(root, attr::EXCLUDED, true)).unwrap();
    let closing = env.library.defer_close(&writer).unwrap();
    closing.writer().commit(Draft::set(root, attr::PROJECT, "two")).unwrap();
    assert!(env.service.overview("one").unwrap().sessions.is_empty());
    let overview = env.service.overview("two").unwrap();
    assert_eq!(overview.cwd.as_deref(), Some("/after"));
    assert_eq!(overview.sessions[0].last_active, 25);
    assert!(overview.sessions[0].excluded);
    assert!(closing.finish(false).unwrap());
    assert_eq!(env.service.projects().unwrap()[0].name, "two");
}

#[tokio::test]
async fn rename_preserves_project_files_and_live_and_closed_sessions() {
    let env = env();
    let svc = &env.service;
    let (from, to) = ("API / v1", "API é / v2");
    let folder = env._dir.path().join("repo");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("guide.md"), "guide").unwrap();
    let settings = ProjectSettings {
        instructions: "Follow the guide".into(),
        pinned: vec![PinnedFile { path: "guide.md".into(), note: Some("start here".into()) }],
        digest_model: Some("digest-model".into()),
        folder: Some(folder.clone()),
        notes_in_context: true,
        jam: omgui_settings::app::JamOverrides { model: Some("@smol".into()), ..Default::default() },
    };
    svc.create(from, &settings).unwrap();
    let note = "- original note\r\n";
    let seen = svc.load_notes(from).unwrap().1.unwrap().file;
    svc.save_notes(from, None, Some((note.into(), seen))).unwrap();

    let cwd = folder.to_str().unwrap();
    let live = open(&env, "live", Some(from), cwd, 10);
    let closed = open(&env, "closed", Some(from), cwd, 20);
    let user_turn = turn(&live, "question", "answer", 11);
    digest(&live, "a saved digest");
    turn(&closed, "another question", "another answer", 21);
    env.library.close("closed").unwrap();

    svc.rename(from, to).unwrap();
    let overview = svc.overview(to).unwrap();
    assert_eq!(overview.settings, settings);
    assert_eq!(overview.cwd.as_deref(), Some(cwd));
    assert_eq!(overview.sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["closed", "live"]);
    let (_shared, saved) = svc.load_notes(to).unwrap();
    assert_eq!(saved.unwrap().file.contents(), Some(note.as_bytes()));
    assert_eq!(svc.load_notes(from).unwrap().1.unwrap().file.contents(), None);
    assert!(svc.projects().unwrap().iter().all(|p| p.name != from));
    assert_eq!(std::fs::read_to_string(folder.join("guide.md")).unwrap(), "guide");

    env.library.close("live").unwrap();
    let store = env.library.store();
    let reopened = Library::new(store.with_root(store.root()).unwrap(), NodeKey([1; 32]), Arc::new(AllowAll));
    for id in ["closed", "live"] {
        let dom = reopened.load(id).unwrap();
        let root = dom.root().unwrap();
        assert_eq!(root.str_attr(attr::ID), Some(id));
        assert_eq!(root.str_attr(attr::CWD), Some(cwd));
        assert_eq!(root.str_attr(attr::PROJECT), Some(to));
    }
    let dom = reopened.load("live").unwrap();
    assert_eq!(digest_of(&dom).unwrap().content.summary, "a saved digest");
    assert_eq!(dom.children_of_kind(user_turn, K::Message).map(|node| node.text.as_str()).collect::<Vec<_>>(), ["question", "answer"]);
}

#[tokio::test]
async fn rename_validates_sources_and_refuses_session_and_file_collisions() {
    let env = env();
    let svc = &env.service;
    let source = open(&env, "source", Some("  implicit  "), "/source", 10);
    let _dest = open(&env, "dest", Some("occupied"), "/dest", 20);
    assert_eq!(svc.rename("missing", "missing").unwrap_err().code, Errc::NotFound);
    assert_eq!(svc.rename("  ", "valid").unwrap_err().code, Errc::InvalidArgument);
    assert_eq!(svc.rename("implicit", "  ").unwrap_err().code, Errc::InvalidArgument);
    assert_eq!(svc.rename("implicit", "occupied").unwrap_err().code, Errc::AlreadyExists);
    svc.create("settings", &ProjectSettings::default()).unwrap();
    assert_eq!(svc.rename("implicit", "settings").unwrap_err().code, Errc::AlreadyExists);
    let path = env._dir.path().join("projects/other.ideas.md");
    std::fs::write(&path, "orphaned notes").unwrap();
    assert_eq!(svc.rename("implicit", "other").unwrap_err().code, Errc::AlreadyExists);
    assert_eq!(std::fs::read_to_string(path).unwrap(), "orphaned notes");
    if env._dir.path().join("projects/Settings.json").exists() {
        assert_eq!(svc.rename("implicit", "Settings").unwrap_err().code, Errc::AlreadyExists);
        assert_eq!(svc.rename("settings", "Settings").unwrap_err().code, Errc::AlreadyExists);
        assert_eq!(svc.rename("Settings", "new").unwrap_err().code, Errc::NotFound);
    }
    svc.rename("implicit", "implicit").unwrap();
    assert_eq!(source.with_dom(|dom| dom.root().unwrap().str_attr(attr::PROJECT).unwrap().to_owned()), "  implicit  ");
    svc.rename("implicit", "  renamed  ").unwrap();
    assert_eq!(svc.overview("renamed").unwrap().sessions[0].id, "source");
    assert_eq!(svc.overview("occupied").unwrap().sessions[0].id, "dest");
    assert!(!env._dir.path().join("projects/renamed.json").exists());
}

#[tokio::test]
async fn rename_restores_settings_when_destination_notes_appear_during_rename() {
    let env = env();
    let dir = env._dir.path().join("projects");
    let svc = &env.service;
    let settings = ProjectSettings { instructions: "keep me".into(), ..Default::default() };
    svc.create("old", &settings).unwrap();
    let seen = svc.load_notes("old").unwrap().1.unwrap().file;
    svc.save_notes("old", None, Some(("old notes".into(), seen))).unwrap();
    let plan = FileSettingsStore::new(&dir).plan_rename("old", "new", false).unwrap();
    std::fs::write(dir.join("new.ideas.md"), "new notes").unwrap();
    assert_eq!(plan.apply().unwrap_err().code, Errc::AlreadyExists);
    assert_eq!(svc.overview("old").unwrap().settings, settings);
    assert_eq!(svc.load_notes("old").unwrap().1.unwrap().text, "old notes");
    assert_eq!(svc.load_notes("new").unwrap().1.unwrap().text, "new notes");
    assert!(!dir.join("new.json").exists());
}
