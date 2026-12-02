use super::process;
use omgui_contracts::harness::{CommandSpec, LoginControl, LoginStrategy, LoginUpdate};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc::{self, UnboundedSender, unbounded_channel};

pub struct CliLogin {
    pub command: CommandSpec,
}

#[async_trait::async_trait]
impl LoginStrategy for CliLogin {
    async fn run(self: Box<Self>, mut controls: mpsc::Receiver<LoginControl>, updates: mpsc::Sender<LoginUpdate>) {
        let mut child = match process::spawn(&self.command) {
            Ok(child) => child,
            Err(err) => return drop(updates.send(LoginUpdate::Failed(err.to_string())).await),
        };
        let mut stdin = child.stdin.take();
        let (text_tx, mut text_rx) = unbounded_channel::<String>();
        if let Some(out) = child.stdout.take() {
            tokio::spawn(pump(out, text_tx.clone()));
        }
        if let Some(err) = child.stderr.take() {
            tokio::spawn(pump(err, text_tx.clone()));
        }
        drop(text_tx);
        let (mut lines, mut url_sent, mut controls_open, mut last) = (LineSplitter::default(), false, true, None);
        loop {
            tokio::select! {
                chunk = text_rx.recv() => {
                    let done = chunk.is_none();
                    let batch = match chunk { Some(chunk) => lines.push(&chunk), None => lines.finish() };
                    for line in batch {
                        if !publish(&updates, line, &mut url_sent, &mut last).await { return; }
                    }
                    if done { break; }
                }
                control = controls.recv(), if controls_open => match control {
                    Some(LoginControl::SubmitInput(text)) => {
                        if let Some(pipe) = stdin.as_mut() {
                            let line = format!("{}\n", text.trim_end_matches(['\r', '\n']));
                            if pipe.write_all(line.as_bytes()).await.is_err() || pipe.flush().await.is_err() { stdin = None; }
                        }
                    }
                    Some(LoginControl::Cancel) => {
                        let update = match child.kill().await {
                            Ok(()) => LoginUpdate::Cancelled,
                            Err(err) => LoginUpdate::Failed(err.to_string()),
                        };
                        return drop(updates.send(update).await);
                    }
                    None => controls_open = false,
                }
            }
        }
        drop(stdin);
        let update = match child.wait().await.map(|status| status.code()) {
            Ok(Some(0)) => LoginUpdate::Succeeded { account: None },
            Ok(Some(code)) => LoginUpdate::Failed(match last {
                Some(line) => format!("login exited with code {code}: {line}"),
                None => format!("login exited with code {code}"),
            }),
            Ok(None) => LoginUpdate::Failed("login was stopped".to_owned()),
            Err(err) => LoginUpdate::Failed(err.to_string()),
        };
        let _ = updates.send(update).await;
    }
}

async fn publish(updates: &mpsc::Sender<LoginUpdate>, line: Line, url_sent: &mut bool, last: &mut Option<String>) -> bool {
    let update = match line {
        Line::Text(text) => match first_url(&text) {
            Some(url) if !*url_sent => {
                *url_sent = true;
                LoginUpdate::Url { url: url.to_owned(), launch_url: None, instructions: None }
            }
            _ if *url_sent && text.ends_with("press Enter:") => LoginUpdate::Prompt { message: text, placeholder: None },
            _ => {
                *last = Some(text.clone());
                LoginUpdate::Progress(text)
            }
        },
        Line::Prompt(message) => LoginUpdate::Prompt { message, placeholder: None },
    };
    updates.send(update).await.is_ok()
}

async fn pump(mut reader: impl AsyncRead + Unpin, out: UnboundedSender<String>) {
    let mut buf = [0u8; 4096];
    while let Ok(n @ 1..) = reader.read(&mut buf).await {
        if out.send(String::from_utf8_lossy(&buf[..n]).into_owned()).is_err() {
            break;
        }
    }
}

fn first_url(text: &str) -> Option<&str> {
    let start = text.find("https://").or_else(|| text.find("http://"))?;
    let rest = &text[start..];
    let end = rest.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']')).unwrap_or(rest.len());
    Some(rest[..end].trim_end_matches(['.', ',', ';']))
}

#[derive(Debug, PartialEq, Eq)]
enum Line {
    Text(String),
    Prompt(String),
}

#[derive(Default)]
struct LineSplitter {
    partial: String,
}

impl LineSplitter {
    fn push(&mut self, chunk: &str) -> Vec<Line> {
        self.partial.push_str(chunk);
        let mut out = Vec::new();
        while let Some(end) = self.partial.find('\n') {
            let line = clean(&self.partial[..=end]);
            self.partial.drain(..=end);
            if !line.is_empty() {
                out.push(Line::Text(line));
            }
        }
        let pending = clean(&self.partial);
        if pending.ends_with([':', '?', '>']) {
            self.partial.clear();
            out.push(Line::Prompt(pending));
        }
        out
    }

    fn finish(&mut self) -> Vec<Line> {
        let rest = clean(&std::mem::take(&mut self.partial));
        if rest.is_empty() { Vec::new() } else { vec![Line::Text(rest)] }
    }
}

fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => {
                    for c in chars.by_ref() {
                        if c.is_ascii_alphabetic() || c == '~' {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            c if c.is_control() && c != '\t' => {}
            c => out.push(c),
        }
    }
    out.trim().to_owned()
}

#[cfg(test)]
mod tests {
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
}
