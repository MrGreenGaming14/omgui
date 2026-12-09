use super::*;

#[test]
fn secret_input_is_never_a_login_frame() {
    let input = |secret| wire::UiRequest::Input { id: "1".into(), title: "Code".into(), placeholder: None, timeout: None, secret };
    assert!(!login_frame(&input(true)));
    assert!(login_frame(&input(false)));
}
