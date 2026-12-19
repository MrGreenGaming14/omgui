use super::invocation;

#[test]
fn accepts_uppercase_invocations_without_lowercasing_arguments() {
    let (graph, args) = invocation("  JAMMIN Deploy Path=\"Some File\"").unwrap();
    assert_eq!(graph, "Deploy");
    assert_eq!(invocation("/jammin Deploy").unwrap().0, "Deploy");
    assert_eq!(args["Path"], "Some File");
    assert!(invocation("Please jammin").is_none());
}
