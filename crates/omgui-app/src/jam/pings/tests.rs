use super::{Unread, digest};

#[test]
fn formats_unread_threads_and_caps_the_digest() {
    let mut text = "Notice".to_owned();
    digest(&mut text, &[], 10);
    assert_eq!(text, "Notice\n\nJam board: 0 unread");

    let unread: Vec<_> = (0..12).map(|i| Unread { post: format!("p{i}"), reply: (i == 1).then(|| "r14".into()),
        channel: "#main".into(), title: format!("Title {i}"), author: "lead".into(), mentions_me: i == 1, created: i }).collect();
    let mut text = String::new();
    digest(&mut text, &unread, 10);
    assert!(text.starts_with("\n\nJam board: 12 unread\n- #main p0 @lead: Title 0\n- #main p1/r14 @lead: Title 1 [mentions you]"));
    assert!(text.ends_with("\n- #main p9 @lead: Title 9\n+2 more"));
    assert!(!text.contains("Title 10"));

    let mut text = String::new();
    digest(&mut text, &unread, 2);
    assert!(text.ends_with("\n- #main p1/r14 @lead: Title 1 [mentions you]\n+10 more"));
    assert!(!text.contains("Title 2"));
}
