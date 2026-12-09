use super::*;

#[test]
fn goal_slash_parses_omps_subcommands_and_bare_objectives() {
    assert_eq!(goal_request(""), Ok(GoalOp::Get));
    assert_eq!(goal_request("  show  "), Ok(GoalOp::Get));
    assert_eq!(goal_request("pause"), Ok(GoalOp::Pause));
    assert_eq!(goal_request("resume now"), Ok(GoalOp::Resume));
    assert_eq!(goal_request("drop"), Ok(GoalOp::Drop));
    assert_eq!(goal_request("set ship it"), Ok(GoalOp::Create { objective: "ship it".into(), token_budget: None }));
    assert!(goal_request("set").is_err());
    assert!(goal_request("budget 5000").is_err(), "a budget subcommand is not an objective");
    assert_eq!(goal_request("ship the release"), Ok(GoalOp::Create { objective: "ship the release".into(), token_budget: None }));
}
