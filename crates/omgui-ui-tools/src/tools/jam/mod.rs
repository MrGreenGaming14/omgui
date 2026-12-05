pub mod board;
pub mod pings;
pub mod runner;

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::sync::Arc;

use iced::{Subscription, Task};
use omgui_bus::SessionId;
use omgui_contracts::harness::Prompt;
use omgui_contracts::tools::{ToolOutput, ToolSpec};
use omgui_core::TurnStatus;
use omgui_jam::board::{AutoState, Board};
use omgui_ui_core::app::{App, Message};
use omgui_ui_core::watch::{PtrKey, Source, watch};
use omgui_ui_session::sessions::Change;
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use tokio::sync::mpsc;

use super::{Msg, StateAccess as _, interop::{self, Operation, Reply, Request}};
pub use board::label_slug;
use board::{ChannelArgs, EditArgs, PostArgs, ReadArgs, ReplyArgs, StatusArgs, TitlesArgs};

pub struct State {
    pings: pings::Queue,
    pub runs: runner::Runs,
    members: HashMap<String, String>,
    start: mpsc::UnboundedSender<Invocation>,
    starts: Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<Invocation>>>,
}

impl Default for State {
    fn default() -> Self {
        let (start, starts) = mpsc::unbounded_channel();
        Self { pings: Default::default(), members: HashMap::new(), start, starts: Arc::new(tokio::sync::Mutex::new(starts)), runs: Default::default() }
    }
}

#[derive(Clone, Debug)]
pub struct Invocation { root: String, graph: String, args: BTreeMap<String, String> }

struct Invocations(Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<Invocation>>>);

impl Source for Invocations {
    type Item = Invocation;
    async fn next(&mut self) -> Option<Invocation> { self.0.lock().await.recv().await }
}

pub(super) fn subscription(app: &App) -> Subscription<Message> {
    let starts = &app.tools().jam.starts;
    let recv = Arc::clone(starts);
    Subscription::batch([
        pings::subscription(app),
        watch(PtrKey(starts), move || Invocations(recv), |request| Some(Message::from(Msg::JamRun(request)))),
    ])
}

pub(super) fn start(app: &mut App, invocation: Invocation) -> Task<Message> {
    let Invocation { root, graph, args } = invocation;
    match runner::start_run(app, &root, &graph, args) {
        Ok(task) => task,
        Err(error) => { app.notify(error); Task::none() }
    }
}

#[derive(Clone, Debug)]
pub enum Op {
    Titles(TitlesArgs), Read(ReadArgs), Post(PostArgs), Edit(EditArgs), Reply(ReplyArgs),
    Status(StatusArgs), Channel(ChannelArgs), Done(runner::DoneArgs),
}

pub fn specs(send: &mpsc::Sender<Request>) -> Vec<ToolSpec> {
    vec![
        spec(send, "board_titles", "Skim visible posts by title, author, reply count, unread and mention flags, plus all member status lines. Optionally filter posts by channel or since (Unix milliseconds). No post or reply content is returned.", Op::Titles),
        spec(send, "board_read", "Open visible threads by post or reply ID, including full post content and every reply. Marks the returned items read.", Op::Read),
        spec(send, "board_post", "Publish a one-line title and Markdown content to the jam board. Omit channel to post to your main channel. Mention another member by @label to ping them.", Op::Post),
        spec(send, "board_edit", "Edit the title or Markdown content of a post you authored, or the content of a reply you authored. Pass only the fields you want to change.", Op::Edit),
        spec(send, "board_reply", "Add a Markdown reply to a thread by post ID. Pings the post author and any @labels you mention.", Op::Reply),
        spec(send, "board_status", "Set your one-line status so other members can skim what you are doing. Use empty text to clear it.", Op::Status),
        spec(send, "board_channel", "Create a private channel or add members to one you can see. Use a #channel name and supply members as @labels from board_titles.", Op::Channel),
        spec(send, "jam_done", "Report your graph node's outcome and summary before ending your turn. Choose one of the outcomes in your opening prompt. Supply items if the graph needs a list for fan-out.", Op::Done),
    ]
}

fn spec<A: DeserializeOwned + JsonSchema + Send + 'static>(send: &mpsc::Sender<Request>, name: &'static str, description: &'static str, op: fn(A) -> Op) -> ToolSpec {
    let send = send.clone();
    ToolSpec::typed(name, description, move |ctx, args| {
        let send = send.clone();
        async move { Ok(match interop::submit(send, ctx.session_id, Operation::Jam(op(args))).await {
            Some(Reply::Jam(Ok(result))) => ToolOutput::text(result), // lint:allow agent tool output
            Some(Reply::Jam(Err(error))) => ToolOutput::error(error),
            _ => interop::problem("interop_busy"),
        }) }
    }).read_only()
}

pub fn handle(app: &mut App, caller: &str, op: Op) -> (Result<String, String>, Task<Message>) {
    let result = (|| {
        let root = root_of(app, caller).ok_or("This session is not in a jam. The user can start one by sending jammin.\n\n0 unread")?;
        board::join(app, &root, caller)?;
        let mut result = match op {
            Op::Done(args) => runner::done(app, caller, args),
            op => board::handle(app, &root, caller, op),
        };
        let snapshot = app.services.boards.load(&root).map_err(|error| error.to_string())?;
        let text = match &mut result { Ok(text) | Err(text) => text };
        let _ = write!(text, "\n\n{} unread", snapshot.unread(caller).len());
        result
    })();
    (result, Task::none())
}

pub fn root_of(app: &App, session: &str) -> Option<String> {
    let root = interop::ancestors(app, session).ok()?.pop()?;
    app.services.boards.exists(&root).then_some(root)
}

pub fn join_as(app: &mut App, root: &str, caller: &str, label: &str) -> Result<(), String> {
    app.services.boards.join(root, caller, label).map_err(|error| error.to_string())?;
    remember(app, root, caller);
    Ok(())
}

fn remember(app: &mut App, root: &str, caller: &str) {
    let members = &mut app.tools_mut().jam.members;
    if !members.get(caller).is_some_and(|known| known == root) {
        members.insert(caller.to_owned(), root.to_owned());
    }
}

const INSTRUCTIONS: &str = "This session is in a jam. Skim with board_titles before asking anyone; it lists visible threads, channels and member status. Use board_read to open threads, board_post to share progress or decisions, board_edit to revise your posts, and board_reply to continue a thread. Use @labels to ping members, board_channel for private channels, and board_status to keep your status current. If you are running a graph node, call jam_done before ending your turn.";

pub fn first_prompt(app: &App, parent: &str) -> Option<String> {
    let root = root_of(app, parent)?;
    opening_prompt(app, &root, "")
}

pub fn opening_prompt(app: &App, root: &str, viewer: &str) -> Option<String> {
    let board = app.services.boards.load(root).ok()?;
    Some(introduction(&board, viewer))
}

fn introduction(board: &Board, viewer: &str) -> String {
    let mut text = INSTRUCTIONS.to_owned();
    text.push_str("\n\nVisible channels:");
    for channel in board.channels_for(viewer) { let _ = write!(text, " {}", channel.name); }
    let mut titles = board.posts.iter().rev().filter(|post| board.can_see(viewer, &post.channel)).take(20).peekable();
    if titles.peek().is_some() { text.push_str("\n\nCurrent board titles:"); }
    for row in titles {
        let _ = write!(text, "\n- {} {} @{}: {}", row.channel, row.id, board.label(&row.author), row.title);
    }
    text
}

fn keyword(text: &str) -> bool {
    text.split(|ch: char| !ch.is_alphanumeric() && ch != '_').any(|word| word.eq_ignore_ascii_case("jammin"))
}

fn invocation(text: &str) -> Option<(String, BTreeMap<String, String>)> {
    let text = text.trim_start();
    let prefix = text.get(.."jammin".len())?;
    if prefix == "jammin" { return omgui_jam::graph::parse_invocation(text); }
    if !prefix.eq_ignore_ascii_case("jammin") || !text[prefix.len()..].starts_with(char::is_whitespace) { return None; }
    omgui_jam::graph::parse_invocation(&format!("jammin{}", &text[prefix.len()..]))
}

pub fn before_send(app: &mut App, session: &SessionId, prompt: &mut Prompt) {
    let mut first = false;
    let id = session.as_str();
    let root = if (prompt.by.is_empty() || prompt.by == "user") && keyword(&prompt.text) {
        let Ok(mut lineage) = interop::ancestors(app, id) else { return };
        let Some(root) = lineage.pop() else { return };
        match app.services.boards.create(&root, "lead") {
            Ok(created) => first = created,
            Err(error) => { app.notify(format!("Can't attach the jam board: {error}")); return; }
        }
        if let Some((graph, args)) = invocation(&prompt.text) {
            let _ = app.tools().jam.start.send(Invocation { root: root.clone(), graph, args });
        }
        root
    } else {
        let Some(root) = root_of(app, id) else { return };
        root
    };
    if root != id { return; }
    if let Ok(board) = app.services.boards.load(&root) {
        if first {
            prompt.text.push_str("\n\n");
            prompt.text.push_str(&introduction(&board, id));
        }
        pings::append_unread(&mut prompt.text, &board, id);
    }
}

pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    let status = match change {
        Change::TurnStarted { session, .. } => Some((session, AutoState::Working)),
        Change::TurnEnded { session, status: TurnStatus::Error, .. } => Some((session, AutoState::Error)),
        Change::TurnEnded { session, .. } => Some((session, AutoState::Idle)),
        Change::DecisionWaiting { session, .. } => Some((session, AutoState::Waiting)),
        Change::Closed(session) => Some((session, AutoState::Done)),
        Change::Loaded(session) => {
            let caller = session.as_str();
            if let Some(root) = root_of(app, caller)
                && app.services.boards.load(&root).is_ok_and(|board| board.member(caller).is_some())
            {
                remember(app, &root, caller);
            }
            None
        }
        _ => None,
    };
    if let Some((id, state)) = status {
        let caller = id.as_str();
        let root = if matches!(change, Change::Closed(_)) {
            let cached = app.tools_mut().jam.members.remove(caller);
            root_of(app, caller).or(cached).or_else(|| app.services.boards.exists(caller).then(|| caller.to_owned()))
        } else { root_of(app, caller) };
        if let Some(root) = root
            && app.services.boards.load(&root).is_ok_and(|board| board.member(caller).is_some())
        {
            let _ = app.services.boards.status(&root, caller, None, Some(state));
        }
    }
    let runner = runner::changed(app, change);
    if let Change::Closed(id) = change { return Task::batch([runner, pings::release_blocked(app, id)]); }
    runner
}

pub fn release(app: &mut App, id: &SessionId) -> Task<Message> { pings::release(app, id) }

#[cfg(test)]
mod tests {
    use super::{invocation, keyword};

    #[test]
    fn detects_only_the_whole_keyword() {
        for text in ["jammin", "Please JAMMIN!", "(JamMin) now", "jammin\nnext"] { assert!(keyword(text), "{text}"); }
        for text in ["jamming", "prejammin", "jammin_thing", "jammin42", "éjammin", ""] { assert!(!keyword(text), "{text}"); }
    }

    #[test]
    fn accepts_uppercase_invocations_without_lowercasing_arguments() {
        let (graph, args) = invocation("  JAMMIN Deploy Path=\"Some File\"").unwrap();
        assert_eq!(graph, "Deploy");
        assert_eq!(args["Path"], "Some File");
        assert!(invocation("Please jammin").is_none());
    }
}
