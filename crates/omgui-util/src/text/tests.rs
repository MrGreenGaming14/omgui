use super::*;

#[test]
fn cuts_and_looks_up() {
    let s = "aé€b";
    [(0, 0), (2, 1), (4, 3), (9, 7)].iter().for_each(|&(i, want)| assert_eq!(s.floor_char_boundary(i), want, "{i}"));
    assert_eq!((clip(s, 5), clip(s, 99)), ("aé", s));
    assert_eq!((first_line("\n  hello world \nx", 5), first_line("hi", 5)), ("hello…".to_owned(), "hi".to_owned()));
    assert_eq!((ellipsize("abcdef", 3), ellipsize("ab cd", 3), ellipsize("abc", 3)), ("abc…".to_owned(), "ab…".to_owned(), "abc".to_owned()));
    assert!(random_hex(8).len() == 16 && random_hex(8) != random_hex(8));
    let mimes = [("x.PNG", Some("image/png")), ("doc.pdf", Some("application/pdf")), ("a.rs", None), ("noext", None)];
    mimes.iter().for_each(|&(p, m)| assert_eq!(mime_of(Path::new(p)), m));
    for (pattern, text, want) in [("*.lan", "db.lan", true), ("d?", "db", true), ("*.lan", "db.lan.x", false), ("a*b*c", "aXbYc", true)] {
        assert_eq!(wildcard_match(pattern, text), want, "{pattern} {text}");
    }
}
