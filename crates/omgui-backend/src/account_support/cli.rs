use super::process;
use omgui_account_api::{CommandSpec, LoginControl, LoginUpdate};
use omgui_account_api::ports::{AccountFuture, LoginStrategy};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc::{self, UnboundedSender, unbounded_channel};

pub struct CliLogin {
    pub command: CommandSpec,
}

impl LoginStrategy<mpsc::Receiver<LoginControl>, mpsc::Sender<LoginUpdate>> for CliLogin {
    fn run(self: Box<Self>, controls: mpsc::Receiver<LoginControl>, updates: mpsc::Sender<LoginUpdate>) -> AccountFuture<'static, ()> {
        Box::pin(self.execute(controls, updates))
    }
}

impl CliLogin {
    async fn execute(self, mut controls: mpsc::Receiver<LoginControl>, updates: mpsc::Sender<LoginUpdate>) {
        let mut child = match process::spawn(&self.command) {
            Ok(child) => child,
            Err(err) => return drop(updates.send(LoginUpdate::Failed(err.message)).await),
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
#[path = "cli_tests.rs"]
mod tests;
