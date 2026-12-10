use super::{invocation, keyword};

#[test]
fn detects_only_the_whole_keyword() {
    for text in ["jammin", "Please JAMMIN!", "(JamMin) now", "jammin\nnext"] { assert!(keyword(text), "{text}"); }
    for text in ["jamming", "prejammin", "jammin_thing", "jammin42", "éjammin", ""] { assert!(!keyword(text), "{text}"); }
}

#[test]
fn accepts_uppercase_invocations_without_lowercasing_arguments() {
    let (graph, args) = invocation("  JAMMIN Deploy Path=\"Some File\"").unwrap();
    assert_eq!(graph, "Deploy");
    assert_eq!(args["Path"], "Some File");
    assert!(invocation("Please jammin").is_none());
}
