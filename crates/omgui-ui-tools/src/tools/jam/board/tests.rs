use super::label_slug;

#[test]
fn slug_makes_titles_and_roles_mentionable() {
    assert_eq!(label_slug("  Review: Build / API #2  "), "review-build-api-2");
    assert_eq!(label_slug("  @QC__review--notes!"), "qc-review-notes");
    assert_eq!(label_slug("🎸 ..."), "agent");
}
