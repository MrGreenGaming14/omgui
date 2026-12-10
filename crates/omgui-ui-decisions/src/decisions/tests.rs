use super::*;

#[test]
fn unattended_timeouts_never_grant_a_delegated_childs_approval() {
    let approval = Decision {
        id: NodeId(1), kind: DecisionKind::Approval, status: omgui_core::DecisionStatus::Waiting, title: Some("Run?".into()), body: "write files".into(), options: vec!["yes".into(), "no".into()],
        multi: false, answer: Vec::new(), by: None, reason: None, fields: None, default: Vec::new(), timeout_ms: Some(1000), created: None, tool: None, harness: Some("omp".into()),
    };
    let policy = |value: &str| UnattendedSettings { approval: Some(DecisionDefault { timeout_secs: 60, answer: value.to_owned(), reason: None }), ..Default::default() };
    let card = Card::new(approval.clone(), 0);
    let values = |configured: &str, delegated| timeout_answer(&card, &policy(configured), delegated).map(|answer| answer.values);
    assert_eq!(values(answer::ALLOW_ONCE, false), Some(vec![answer::ALLOW_ONCE.to_owned()]));
    assert_eq!(values(answer::ALLOW_ONCE, true), None, "a delegated child's approval waits for the user");
    assert_eq!(values(answer::DENY, true), Some(vec![answer::DENY.to_owned()]), "refusals still apply");
    for (default, permitted) in [(answer::ALLOW_ONCE, false), (answer::ALLOW_SESSION, false), (answer::DENY, true)] {
        let card = Card::new(Decision {
            options: vec![answer::ALLOW_SESSION.into()], timeout_ms: Some(1000), default: vec![default.into()], ..approval.clone()
        }, 0);
        assert_eq!(timeout_answer(&card, &policy(answer::DENY), false).unwrap().values, [default]);
        assert_eq!(timeout_answer(&card, &policy(answer::ALLOW_ONCE), true).is_some(), permitted);
    }
}
