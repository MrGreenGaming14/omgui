use super::*;
use crate::testing::{FakeHarness, TestApp};
use iced::widget::text_editor::{Action, Edit as TextEdit, Motion};

#[test]
fn the_form_edits_creates_deletes_and_refuses_stale_rules() {
    use Message::*;
    let mut test = TestApp::with(FakeHarness::new("omp"));
    let dir = test.dir.path().join("omp");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.yml"), "modelRoles:\n  default: provider/model\n  DEEP: provider/deep\n").unwrap();
    std::fs::write(dir.join("RULES.md"), "## Deep Mode\nWhen the active model role is `DEEP`.\nOriginal.\n").unwrap();
    let paste = |text: &str| Text(Action::Edit(TextEdit::Paste(std::sync::Arc::new(text.to_owned()))));
    type Check = fn(&State, &str) -> bool;
    // (messages, check of the area and RULES.md afterwards)
    let cases: Vec<(Vec<Message>, Check)> = vec![
        (vec![Open], |s, _| s.workflows.iter().any(|w| w.role == "DEEP" && matches!(w.rules, Rules::HandWritten { .. }))),
        (vec![Select("DEEP".into()), Text(Action::Move(Motion::DocumentEnd)), paste("Updated.\n"), Save], |_, rules| rules.contains("Original.\nUpdated.")),
        (
            vec![New, Name("Review".into()), Access("reader".into(), super::Access::Allow), Routing("reader".into(), "Check examples.".into()), AddStep, Step(0, "Read.".into()), AddStep, Step(1, "Sum up.".into()), SwapStep(0), Save],
            |s, rules| s.previous_role.as_deref() == Some("REVIEW") && rules.contains("<!-- omp-gui:workflow REVIEW -->") && rules.contains("Check examples.") && rules.find("Sum up.") < rules.find("Read."),
        ),
        (vec![Select("REVIEW".into()), Delete, ConfirmDelete], |s, rules| !rules.contains("REVIEW") && s.workflows.iter().all(|w| w.role != "REVIEW")),
    ];
    for (i, (messages, check)) in cases.into_iter().enumerate() {
        for message in messages {
            test.send(crate::app::Message::area(message));
        }
        assert!(check(test.area::<State>(), &std::fs::read_to_string(dir.join("RULES.md")).unwrap()), "case {i}");
    }
    std::fs::write(dir.join("RULES.md"), "## Deep Mode\nChanged elsewhere.\n").unwrap();
    for (messages, conflict) in [(vec![Select("DEEP".into()), Save], true), (vec![Reload], false)] {
        messages.into_iter().for_each(|message| test.send(crate::app::Message::area(message)));
        assert_eq!(test.area::<State>().error.as_ref().is_some_and(|e| e.code == Errc::Conflict), conflict);
    }
}
