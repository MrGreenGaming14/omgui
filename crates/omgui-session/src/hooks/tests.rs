use omgui_core::DomEdit;
use super::*;

#[test]
fn rule_front_matter_survives_lines_that_are_not_yaml() {
    let text = "---\ndescription: Style: Rust\nglobs: *.rs\nalwaysApply: true\n---\nUse rustfmt.\n";
    let rule = parse_rule("style".into(), "style.md".into(), text);
    assert!(rule.always);
    assert_eq!(rule.description.as_deref(), Some("Style: Rust"));
    assert_eq!(rule.body, "Use rustfmt.");
}

#[test]
fn predictions_drop_quotes_skips_and_rambling() {
    for (reply, want) in [
        ("  run the tests\n", Some("run the tests")),
        ("\"ship it\"", Some("ship it")),
        ("\u{201C}looks good, merge\u{201D}", Some("looks good, merge")),
        ("`cargo test`", Some("cargo test")),
        ("say \"hi\" to them", Some("say \"hi\" to them")),
        ("NO_PREDICTION", None),
        ("\"\"", None),
        ("", None),
    ] {
        assert_eq!(parse_prediction(reply).as_deref(), want, "{reply:?}");
    }
    assert_eq!(parse_prediction(&"word ".repeat(120)), None, "rambling is not a prompt");
}

#[test]
fn alternatives_drop_markers_preambles_repeats_and_extras() {
    let reply = "Here are some options:\n1. run the tests\n2) Run the tests!\n- \"open a PR\"\n\n* ship it\n\u{2022} fix lint\nmore";
    assert_eq!(parse_predictions(reply), ["run the tests", "open a PR", "ship it", "fix lint"]);
    assert_eq!(parse_predictions("- 2024 release:\nship it"), ["ship it"], "a colon line before others is a preamble");
    assert_eq!(parse_predictions("NO_PREDICTION\nship it"), Vec::<String>::new(), "a skip first declines them all");
    assert_eq!(parse_predictions("ship it\nNO_PREDICTION"), ["ship it"]);
    assert_eq!(parse_predictions("-flag stays\n10x faster"), ["-flag stays", "10x faster"], "a marker needs a space after it");
}

#[test]
fn predictions_see_typed_prompts_and_final_replies_of_the_newest_turns() {
    let mut dom = Dom::new();
    let session = [(attr::ID, Value::from("s")), (attr::HARNESS, "echo".into()), (attr::NODE, "me".into()), (attr::CREATED, Value::Int(1))];
    let root = dom.commit(Draft::insert(omgui_core_api::DOCUMENT, ElementKind::Session, session, ""), 0).unwrap().node;
    let long_reply = format!("{} Done.", "x".repeat(3 * PREDICTION_CONTEXT));
    let add_turn = |dom: &mut Dom, messages: [(&str, &str, &str); 4]| {
        let turn = dom.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, "done")], ""), 0).unwrap().node;
        for (role, extra, text) in messages {
            let attrs = [(attr::ROLE, role), (if extra == "thinking" { attr::KIND } else { attr::BY }, extra)];
            dom.commit(Draft::insert(turn, ElementKind::Message, attrs, text), 0).unwrap();
        }
    };
    let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let model: Summarize = {
        let seen = seen.clone();
        std::sync::Arc::new(move |_: String, input: String| -> futures::future::BoxFuture<'static, Result<String>> {
            *seen.lock().unwrap() = input;
            Box::pin(async { Ok("open a PR".to_owned()) })
        })
    };
    let ask = |dom: &Dom| {
        assert_eq!(futures::executor::block_on(predict_prompt(model.clone(), dom, false).expect("a conversation")), ["open a PR"]);
        seen.lock().unwrap().clone()
    };
    add_turn(&mut dom, [("user", "", "fix the build"), ("assistant", "", "Looking at the build"), ("assistant", "thinking", "hmm"), ("assistant", "", "Fixed; tests pass.")]);
    assert!(ask(&dom).starts_with("user: fix the build\nassistant: Fixed; tests pass.\n</conversation>"), "a turn's final reply, no thinking");
    add_turn(&mut dom, [("user", "", "now the docs"), ("user", "delegate", "relayed note"), ("assistant", "", long_reply.as_str()), ("system", "", "advisor note")]);
    let reply = &long_reply[long_reply.len() - PREDICTION_MESSAGE..];
    let input = ask(&dom);
    assert!(input.starts_with("user: fix the build\n") && input.contains(&format!("\nuser: now the docs\nassistant: {reply}\n</conversation>")), "a long reply keeps its end");
    let silent: Summarize = std::sync::Arc::new(|_: String, _: String| -> futures::future::BoxFuture<'static, Result<String>> { Box::pin(async { Ok(String::new()) }) });
    assert!(predict_prompt(silent, &Dom::new(), false).is_none());
}
