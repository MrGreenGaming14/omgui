use super::*;

#[test]
fn derived_title_cuts_on_a_char_boundary_and_skips_the_role_note() {
    let title = prompt_line(&"é".repeat(80)).expect("title");
    assert_eq!((title.chars().count(), title.ends_with('…')), (DERIVED_TITLE_CHARS + 1, true));
    assert_eq!(prompt_line(&format!("{}\n\nFix the deploy", role_note("CODE"))).as_deref(), Some("Fix the deploy"));
    assert_eq!(prompt_line(&role_note("CODE")), None);
}
