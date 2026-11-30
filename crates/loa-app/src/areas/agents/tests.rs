use super::*;
use crate::testing::{FakeHarness, TestApp};

#[test]
fn the_form_writes_replaces_toggles_and_deletes_agent_files() {
    use Message::*;
    let mut other = TestApp::with(FakeHarness::new("fake-a"));
    other.send(crate::app::Message::area(Open));
    assert_eq!((other.app.ctx.screen(), other.notice()), (None, OMP_ONLY));
    let mut test = TestApp::with(FakeHarness::new("omp"));
    test.area_mut::<State>().use_tools(vec!["read".into(), "grep".into()]);
    let agent_dir = test.dir.path().join("omp");
    // (messages, agent files afterwards as (file name, description), whether the name is reported, notice prefix)
    let cases: Vec<(Vec<Message>, &[(&str, &str)], bool, &str)> = vec![
        (vec![Open, Description("Does things".into()), Save], &[], true, ""),
        (vec![Name("reviewer".into()), Tool("grep".into(), true), Save], &[("reviewer.md", "Does things")], false, "Saved reviewer. omp sessions"),
        (vec![Open, Name("reviewer".into()), Description("Second".into()), Save], &[("reviewer.md", "Does things")], false, "Saved"),
        (vec![Confirm], &[("reviewer.md", "Second")], false, "Saved reviewer."),
        (vec![Toggle], &[("reviewer.md.disabled", "Second")], false, "Disabled reviewer."),
        (vec![Template("Copy of reviewer".into()), Save], &[("reviewer-copy.md", "Second"), ("reviewer.md.disabled", "Second")], false, "Saved reviewer-copy."),
        (vec![Delete, Cancel, Delete, Confirm], &[("reviewer.md.disabled", "Second")], false, "Deleted reviewer-copy."),
    ];
    for (i, (messages, want, name_error, notice)) in cases.into_iter().enumerate() {
        for message in messages {
            test.send(crate::app::Message::area(message));
        }
        let mut files: Vec<(String, String)> = agents::list(&agent_dir, None).0.iter().map(|f| (f.path.file_name().unwrap().to_string_lossy().into_owned(), f.definition.description().to_owned())).collect();
        files.sort();
        assert_eq!(files, want.iter().map(|(f, d)| ((*f).to_owned(), (*d).to_owned())).collect::<Vec<_>>(), "case {i}");
        assert_eq!(test.area::<State>().errors.iter().any(|e| e.field == "name"), name_error, "case {i}");
        assert!(test.notice().starts_with(notice), "case {i}: {}", test.notice());
    }
}
