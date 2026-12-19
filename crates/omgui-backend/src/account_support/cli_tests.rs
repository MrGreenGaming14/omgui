use super::*;
use crate::account_support::fake_program;

#[test]
fn splits_lines_strips_escapes_and_spots_prompts() {
    let mut lines = LineSplitter::default();
    assert_eq!(lines.push("\u{1b}[1mOpening\u{1b}[0m https://auth.example/x?y=1.\r\nPaste code"), vec![Line::Text("Opening https://auth.example/x?y=1.".into())]);
    assert_eq!(lines.push(" here: "), vec![Line::Prompt("Paste code here:".into())]);
    assert_eq!(first_url("Opening https://auth.example/x?y=1."), Some("https://auth.example/x?y=1"));
}

async fn login(script: &str, inputs: Vec<LoginControl>) -> Vec<LoginUpdate> {
    let dir = tempfile::tempdir().unwrap();
    let program = fake_program(dir.path(), "cli", script);
    let (control_tx, control_rx) = mpsc::channel(16);
    let (update_tx, mut update_rx) = mpsc::channel(16);
    let run = tokio::spawn(Box::new(CliLogin { command: CommandSpec::new(&program, ["login"]) }).run(control_rx, update_tx));
    let mut seen = Vec::new();
    let mut inputs = inputs.into_iter();
    while let Some(update) = update_rx.recv().await {
        if matches!(update, LoginUpdate::Prompt { .. }) && let Some(input) = inputs.next() {
            control_tx.send(input).await.unwrap();
        }
        seen.push(update);
    }
    run.await.unwrap();
    seen
}

#[tokio::test]
async fn relays_url_prompt_input_and_cancel() {
    let script = "echo 'Visit https://claude.example/oauth?code=abc to sign in'\nprintf 'Paste code here: '\nread code\necho \"Logged in with $code\"";
    assert_eq!(login(script, vec![LoginControl::SubmitInput("XYZ".into())]).await, [
        LoginUpdate::Url { url: "https://claude.example/oauth?code=abc".into(), launch_url: None, instructions: None },
        LoginUpdate::Prompt { message: "Paste code here:".into(), placeholder: None },
        LoginUpdate::Progress("Logged in with XYZ".into()),
        LoginUpdate::Succeeded { account: None },
    ]);
    let cancelled = login("printf 'Code: '\nread code", vec![LoginControl::Cancel]).await;
    assert_eq!(cancelled.last(), Some(&LoginUpdate::Cancelled));
}

#[tokio::test]
async fn relays_a_newline_terminated_code_prompt() {
    let script = "echo 'Visit https://example.test/login'\necho 'Paste the authorization code and press Enter:'\nread code";
    assert_eq!(login(script, vec![LoginControl::SubmitInput("XYZ".into())]).await, [
        LoginUpdate::Url { url: "https://example.test/login".into(), launch_url: None, instructions: None },
        LoginUpdate::Prompt { message: "Paste the authorization code and press Enter:".into(), placeholder: None },
        LoginUpdate::Succeeded { account: None },
    ]);
}
