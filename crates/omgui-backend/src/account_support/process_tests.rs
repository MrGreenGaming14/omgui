use super::*;

#[tokio::test]
async fn output_captures_streams_exit_code_env_and_cwd() {
    let dir = tempfile::tempdir().unwrap();
    let program = crate::account_support::fake_program(dir.path(), "tool", "printf 'out:%s:%s' \"$1\" \"$OMGUI_TEST_VAR\"\nprintf 'err' >&2\nexit 3");
    let mut spec = CommandSpec::new(&program, ["first arg"]);
    spec.env.push(("OMGUI_TEST_VAR".into(), "v1".into()));
    spec.current_dir = Some(dir.path().into());
    let out = output(&spec).await.unwrap();
    assert_eq!((out.code, out.stdout.as_str(), out.stderr.as_str()), (Some(3), "out:first arg:v1", "err"));
    let missing = CommandSpec::new(dir.path().join("absent"), ["x"]);
    assert_eq!(output(&missing).await.unwrap_err().code, omgui_util_api::error::Errc::NotFound);
}
