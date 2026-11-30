use super::*;
use crate::terminal::emulator::ViewportCell;
use alacritty_terminal::{index::Side, selection::SelectionType};
use futures::StreamExt;
use iced::keyboard::{Key, Modifiers};
use iced_runtime::{Action, clipboard::Action as Clip, task::into_stream};
use std::time::Duration;

const ID: TabId = TabId(1);
fn state() -> State { State::new(Metrics { font: iced::Font::MONOSPACE, font_size: 14.0, cell: iced::Size::new(8.0, 16.0) }, LocalShell::login_shell(std::env::temp_dir())) }
fn remote(host: &str) -> Target { Target::Remote { host: host.into() } }
fn data(id: TabId, b: &'static [u8]) -> Message { Message::Output(id, Ok(ChannelRead::Data(Bytes::from_static(b)))) }
fn key(k: &str, modifiers: Modifiers) -> Message { Message::Canvas(ID, CanvasEvent::Key { key: Key::Character(k.into()), modifiers, text: Some(k.into()) }) }

/// Input and clipboard writes per message sequence, on a tab whose channel never opens so its input stays queued.
#[test]
fn messages_queue_input_and_write_the_clipboard() {
    let clip = if cfg!(target_os = "macos") { Modifiers::LOGO } else { Modifiers::CTRL | Modifiers::SHIFT };
    let canvas = |e| Message::Canvas(ID, e);
    let start = canvas(CanvasEvent::SelectStart { cell: ViewportCell { col: 0, row: 0 }, side: Side::Left, kind: SelectionType::Simple });
    let update = canvas(CanvasEvent::SelectUpdate { cell: ViewportCell { col: 4, row: 0 }, side: Side::Right });
    let bytes = |b: &[u8]| Input::Bytes(Bytes::copy_from_slice(b));
    let cases: Vec<(Vec<Message>, Vec<Input>, &[&str])> = vec![
        (vec![key("l", Modifiers::empty()), key("c", Modifiers::CTRL)], vec![bytes(b"l"), bytes(b"\x03")], &[]),
        (vec![data(ID, b"ab\x1b[6n")], vec![bytes(b"\x1b[1;3R")], &[]),
        (vec![canvas(CanvasEvent::Resized(GridSize::new(60, 20)))], vec![Input::Resize(GridSize::new(60, 20))], &[]),
        (vec![data(ID, b"\x1b[?1049h"), canvas(CanvasEvent::Scroll(2))], vec![bytes(b"\x1b[A\x1b[A")], &[]),
        (vec![data(ID, b"\x1b[?2004h"), Message::Paste(ID, Some("make\x1b\ntest".into()))], vec![bytes(b"\x1b[200~make\ntest\x1b[201~")], &[]),
        (vec![Message::Paste(ID, Some("a\nb\r\nc".into()))], vec![bytes(b"a\rb\rc")], &[]),
        (vec![data(ID, b"hello world"), start, update, canvas(CanvasEvent::SelectEnd), key("C", clip)], vec![], &["hello", "hello"]),
        (vec![data(ID, b"\x1b]52;c;aGk=\x07")], vec![], &["hi"]),
    ];
    for (messages, want_sent, want_clip) in cases {
        let (mut s, mut clipped) = (state(), Vec::new());
        let _ = s.open(remote("h"));
        for m in messages {
            let action = into_stream(s.update(m)).and_then(|mut actions| futures::executor::block_on(actions.next()));
            if let Some(Action::Clipboard(Clip::Write { contents, .. })) = action { clipped.push(contents) }
        }
        let pending = s.tabs[0].pending.as_mut().unwrap();
        assert_eq!((std::iter::from_fn(|| pending.try_recv().ok()).collect::<Vec<_>>(), clipped), (want_sent, want_clip.iter().map(ToString::to_string).collect()));
    }
    let mut s = state();
    let (a, b) = (s.open(remote("a")).0, s.open(remote("b")).0);
    for m in [data(b, b"\x1b]0;vim\x07last words"), Message::Select(a), Message::Close(a), Message::Output(b, Err("broken pipe".into())), Message::Output(b, Err("later".into()))] {
        let _ = s.update(m);
    }
    let tab = s.tab(b).unwrap();
    assert_eq!((s.tabs().collect::<Vec<_>>(), s.active, tab.title.as_str(), &tab.status), (vec![b], Some(b), "vim", &Status::Failed("broken pipe".into())));
    let _ = s.update(Message::Output(b, Ok(ChannelRead::Closed { exit_code: Some(0) })));
    assert!(s.is_empty() && s.active.is_none());
}

/// A real shell (`/bin/sh`, or `cmd.exe` on ConPTY): cwd, input, resize, exit status, and the cwd and remote checks.
#[tokio::test]
async fn a_local_shell_runs_in_its_cwd_resizes_and_reports_its_exit_status() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().canonicalize().unwrap();
    let printed = cwd.to_str().unwrap().trim_start_matches(r"\\?\").to_owned();
    let (program, args, script): (&str, &[&str], &str) = if cfg!(windows) {
        ("cmd.exe", &["/D", "/Q"], "cd&powershell.exe -NoProfile -Command \"'{0} {1}' -f [Console]::WindowHeight,[Console]::WindowWidth\"&echo %LOA_MARK%&exit 3\r")
    } else {
        ("/bin/sh", &[], "pwd; stty size; echo $LOA_MARK; exit 3\n")
    };
    let mut command = portable_pty::CommandBuilder::new(program);
    command.args(args.iter().copied());
    command.env("PS1", "$ ");
    command.env("LOA_MARK", "done-42");
    let mut ch = crate::terminal::local::spawn(std::path::Path::new(&printed), GridSize::default(), command).unwrap();
    ch.writer.resize(GridSize::new(132, 43)).await.unwrap();
    ch.writer.write(Bytes::from_static(script.as_bytes())).await.unwrap();
    let mut out = String::new();
    let drain = async {
        loop {
            match ch.reader.read().await.expect("read") {
                ChannelRead::Data(b) => {
                    // ConPTY asks for the cursor position at startup and waits for the answer.
                    if b.windows(4).any(|window| window == b"\x1b[6n") {
                        ch.writer.write(Bytes::from_static(b"\x1b[1;1R")).await.unwrap();
                    }
                    out.push_str(&String::from_utf8_lossy(&b));
                }
                ChannelRead::Closed { exit_code } => return exit_code,
            }
        }
    };
    let exit = tokio::time::timeout(Duration::from_secs(10), drain).await;
    assert_eq!(exit.unwrap_or_else(|_| panic!("exits in time; output: {out:?}")), Some(3));
    assert!(out.contains(&printed) && out.contains("43 132") && out.contains("done-42"), "{out}");
    let shell = LocalShell::login_shell(cwd.join("missing"));
    assert_eq!(crate::terminal::open(Target::Local(shell), GridSize::default(), None).await.unwrap_err().code, loa_util::error::Errc::NotFound);
    assert_eq!(crate::terminal::open(remote("h"), GridSize::default(), None).await.unwrap_err().code, loa_util::error::Errc::Unsupported);
}
