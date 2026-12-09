use super::*;

#[test]
fn only_web_urls_open_and_the_url_stays_one_argument() {
    for url in ["file:///etc/passwd", "javascript:alert(1)"] {
        assert_eq!(SystemUrlOpener.open_url(url).unwrap_err().code, Errc::InvalidArgument, "{url}");
    }
    let url = "https://example.com/a?x=1&y=2";
    assert_eq!(opener_command(url).1.last(), Some(&url));
    assert_eq!(validate_model_name("model", "a b").unwrap_err().code, Errc::InvalidArgument);
}

#[test]
fn open_path_rejects_absent_paths() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(SystemUrlOpener.open_path(&dir.path().join("file")).unwrap_err().code, Errc::NotFound);
}
