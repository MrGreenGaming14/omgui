use super::{AutoState, Board, CONTENT_MAX, Event, MAIN, TITLE_MAX, USER, add_mentions, field, label_byte, mentions, number, strings};
use omgui_bus::{Authorize, Journal, JournalOptions, Listing, NodeKey, SessionId, SessionWriter, Store, WriterConfig};
use omgui_core::{Dom, Draft, ElementKind as K, Node, NodeId, Value, attr};
use omgui_settings::app::JamOverrides;
use omgui_util::LockExt;
use omgui_util::error::{Context, Errc, Error, Result, fail};
use omgui_util::time::now_ms;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use tokio::sync::{broadcast, watch};

#[derive(Clone)]
pub struct Boards(Arc<Inner>);

pub enum BoardSnapshot {
    Missing,
    Unchanged,
    Changed { revision: u64, board: Arc<Board> },
}

// A journal has one exclusive writer; handles to the same directory share it.
static OPEN: LazyLock<Mutex<HashMap<PathBuf, Weak<Inner>>>> = LazyLock::new(Mutex::default);

struct Inner {
    store: Store,
    live: Mutex<HashMap<String, Arc<Live>>>,
    presence: Mutex<HashMap<String, HashMap<String, AutoState>>>,
    authorize: Arc<dyn Authorize>,
    events: broadcast::Sender<Event>,
    changes: watch::Sender<u64>,
}

struct Live {
    writer: SessionWriter,
    order: Mutex<()>,
    view: Mutex<Option<(u64, Arc<Board>)>>,
}

impl Live {
    fn snapshot(&self, root: &str) -> Result<(u64, Arc<Board>)> {
        let mut view = self.view.locked();
        self.writer.with_dom(|dom| {
            let revision = dom.seq();
            if let Some((_, board)) = view.as_ref().filter(|(seq, _)| *seq == revision) {
                return Ok((revision, Arc::clone(board)));
            }
            let board = Arc::new(Board::project(dom, board_root(dom, root)?)?);
            *view = Some((revision, Arc::clone(&board)));
            Ok((revision, board))
        })
    }
}

fn validate_permissions(mode: &str) -> Result<()> {
    if matches!(mode, "ask" | "tools" | "full") { Ok(()) }
    else { fail(Errc::InvalidArgument, format!("Unknown jam permission mode {mode:?}.")) }
}

struct OwnerOnly;

impl Authorize for OwnerOnly {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> {
        fail(Errc::PermissionDenied, "Write to this jam board from the owning app.")
    }
}

impl Boards {
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir).with_context(|| dir.display())?;
        let dir = dir.canonicalize().with_context(|| dir.display())?;
        let mut open = OPEN.locked();
        if let Some(inner) = open.get(&dir).and_then(Weak::upgrade) { return Ok(Self(inner)); }
        open.retain(|_, inner| inner.strong_count() != 0);
        let store = Store::new(dir.clone(), JournalOptions::default())?;
        let (events, _) = broadcast::channel(256);
        let (changes, _) = watch::channel(0);
        let inner = Arc::new(Inner { store, live: Mutex::default(), presence: Mutex::default(),
            authorize: Arc::new(OwnerOnly), events, changes });
        open.insert(dir, Arc::downgrade(&inner));
        Ok(Self(inner))
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> { self.0.events.subscribe() }

    pub fn changes(&self) -> watch::Receiver<u64> { self.0.changes.subscribe() }

    pub fn exists(&self, root: &str) -> bool {
        self.0.live.locked().contains_key(root) || self.0.store.inspect(root).is_ok_and(|info| info.last_seq != 0)
    }

    pub fn roots(&self) -> Result<Vec<String>> {
        Ok(self.0.store.list()?.into_iter().filter_map(|entry| match entry {
            Listing::Session(info) if info.last_seq != 0 => Some(info.id),
            Listing::Unreadable { id, .. } => Some(id),
            _ => None,
        }).collect())
    }

    pub fn create(&self, root: &str, root_label: &str, permissions: &str) -> Result<bool> {
        let mut live = self.0.live.locked();
        if live.contains_key(root) { return Ok(false); }
        let (journal, dom) = match self.0.store.open(root) {
            Ok(journal) => {
                let dom = journal.load()?;
                (journal, dom)
            }
            Err(error) if error.code == Errc::NotFound => {
                validate_label(root_label)?;
                validate_permissions(permissions)?;
                match self.0.store.create(root) {
                    Ok(journal) => (journal, Dom::new()),
                    Err(error) if error.code == Errc::AlreadyExists => {
                        let journal = self.0.store.open(root)?;
                        let dom = journal.load()?;
                        (journal, dom)
                    }
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        };
        let is_new = dom.root().is_none();
        if !is_new { board_root(&dom, root)?; }
        let board = self.live(root, journal, dom);
        if is_new {
            validate_label(root_label)?;
            validate_permissions(permissions)?;
            let id = board.writer.with_dom(Dom::next_id);
            let now = now_ms();
            let mut drafts = vec![
                Draft::insert(NodeId::DOCUMENT, K::Board,
                    [(attr::ID, Value::from(root)), (attr::CREATED, now.into()), (attr::PERMISSIONS, permissions.into())], ""),
                new_member(id, USER, USER, now),
                Draft::insert(id, K::Channel, [(attr::NAME, Value::from(MAIN)), (attr::CREATED, now.into())], ""),
            ];
            if root != USER { drafts.push(new_member(id, root, if root_label == USER { "user-2" } else { root_label }, now)); }
            board.writer.commit_batch_if_revision(0, drafts)?;
        }
        live.insert(root.to_owned(), board);
        if is_new { self.publish(Event::Created { root: root.into() }); }
        Ok(is_new)
    }

    pub fn load(&self, root: &str) -> Result<Arc<Board>> {
        self.attach(root)?.snapshot(root).map(|(_, board)| board)
    }

    /// Read current board state without acquiring an exclusive journal writer.
    pub fn snapshot(&self, root: &str) -> Result<Option<Arc<Board>>> {
        match self.snapshot_since(root, None)? {
            BoardSnapshot::Changed { board, .. } => Ok(Some(board)),
            BoardSnapshot::Missing => Ok(None),
            BoardSnapshot::Unchanged => unreachable!("no revision was supplied"),
        }
    }

    /// Read a consistent projection and journal sequence without projecting a
    /// board again if the reader already has that revision.
    pub fn snapshot_since(&self, root: &str, known: Option<u64>) -> Result<BoardSnapshot> {
        let live = self.0.live.locked().get(root).cloned();
        if let Some(live) = live {
            if known.is_some_and(|known| live.writer.seq() == known) { return Ok(BoardSnapshot::Unchanged); }
            let (revision, board) = live.snapshot(root)?;
            return Ok(BoardSnapshot::Changed { revision, board });
        }
        if let Some(known) = known {
            match self.0.store.inspect(root) {
                Ok(info) if info.last_seq == 0 => return Ok(BoardSnapshot::Missing),
                Ok(info) if info.last_seq == known => return Ok(BoardSnapshot::Unchanged),
                Ok(_) => {}
                Err(error) if error.code == Errc::NotFound => return Ok(BoardSnapshot::Missing),
                Err(error) => return Err(error),
            }
        }
        let dom = match self.0.store.read(root) {
            Ok(dom) => dom,
            Err(error) if error.code == Errc::NotFound => return Ok(BoardSnapshot::Missing),
            Err(error) => return Err(error),
        };
        if dom.root().is_none() { return Ok(BoardSnapshot::Missing); }
        let board = Arc::new(Board::project(&dom, board_root(&dom, root)?)?);
        Ok(BoardSnapshot::Changed { revision: dom.seq(), board })
    }

    pub fn join(&self, root: &str, member: &str, label: &str) -> Result<String> {
        self.change(root, |dom, board| {
            if let Some(node) = find(dom, board, K::Member, attr::SESSION, member) {
                return Ok(Change::unchanged(field(node, attr::NAME).to_owned()));
            }
            validate_label(label)?;
            let used: HashSet<&str> = dom.children_of_kind(board, K::Member).map(|node| field(node, attr::NAME)).collect();
            let label = if used.contains(label) {
                (2..).map(|suffix| format!("{label}-{suffix}")).find(|label| !used.contains(label.as_str())).expect("a free label")
            } else { label.to_owned() };
            let draft = new_member(board, member, &label, now_ms());
            Ok(Change::one(label, draft, Event::Joined { root: root.into(), member: member.into() }))
        })
    }

    pub fn post(&self, root: &str, author: &str, channel: Option<&str>, title: &str, content: &str) -> Result<String> {
        self.change(root, |dom, board| {
            require_member(dom, board, author)?;
            let channel = channel.unwrap_or(MAIN);
            let target = require_channel(dom, board, channel)?;
            require_visible(target, author)?;
            check_title(title)?;
            check_content(content)?;
            let id = format!("p{}", dom.next_id());
            let mentions = post_mentions(title, content);
            let attrs = [(attr::ID, Value::from(id.as_str())), (attr::TITLE, title.into()), (attr::BY, author.into()),
                (attr::MENTIONS, list(&mentions)), (attr::CREATED, now_ms().into())];
            let draft = Draft::insert(target.id, K::Post, attrs, content);
            let event = Event::Posted { root: root.into(), post: id.clone(), channel: channel.into(), author: author.into(), mentions };
            Ok(Change::one(id, draft, event))
        })
    }

    pub fn edit(&self, root: &str, by: &str, id: &str, title: Option<&str>, content: Option<&str>) -> Result<()> {
        self.change(root, |dom, board| {
            require_member(dom, board, by)?;
            let (node, post) = require_item(dom, id)?;
            if by != field(node, attr::BY) {
                return fail(Errc::PermissionDenied, "Edit only posts or replies you authored.");
            }
            let mut drafts = Vec::new();
            if let Some(title) = title {
                if node.kind == K::Reply { return fail(Errc::InvalidArgument, "Edit the reply content without supplying a title."); }
                check_title(title)?;
                set_changed(&mut drafts, node, attr::TITLE, title);
            }
            if let Some(content) = content {
                check_content(content)?;
                if node.text != content { drafts.push(Draft::set_text(node.id, content)); }
            }
            if drafts.is_empty() { return Ok(Change::unchanged(())); }
            let title = title.or_else(|| node.str_attr(attr::TITLE)).unwrap_or_default();
            let mentions = post_mentions(title, content.unwrap_or(&node.text));
            if !strings(node, attr::MENTIONS).eq(mentions.iter().map(String::as_str)) {
                drafts.push(Draft::set(node.id, attr::MENTIONS, mentions));
            }
            drafts.push(Draft::set(node.id, attr::EDITED, now_ms()));
            Ok(Change::batch((), drafts, Event::Edited { root: root.into(), post: field(post, attr::ID).to_owned(),
                reply: (node.kind == K::Reply).then(|| id.to_owned()) }))
        })
    }

    pub fn delete(&self, root: &str, by: &str, id: &str) -> Result<()> {
        self.change(root, |dom, board| {
            require_member(dom, board, by)?;
            let (node, post) = require_item(dom, id)?;
            if by != USER && by != field(node, attr::BY) {
                return fail(Errc::PermissionDenied, "Delete only posts or replies you authored, or ask the user to delete them.");
            }
            Ok(Change::one((), Draft::remove(node.id), Event::Deleted { root: root.into(), post: field(post, attr::ID).to_owned(),
                reply: (node.kind == K::Reply).then(|| id.to_owned()) }))
        })
    }

    pub fn reply(&self, root: &str, author: &str, post: &str, content: &str) -> Result<String> {
        self.change(root, |dom, board| {
            require_member(dom, board, author)?;
            let (node, parent) = require_item(dom, post)?;
            let channel = post_channel(dom, parent);
            require_visible(channel, author)?;
            if node.kind == K::Reply { return fail(Errc::InvalidArgument, "Reply to the thread's post ID, not a reply ID."); }
            check_content(content)?;
            let id = format!("r{}", dom.next_id());
            let mentions = mentions(content);
            let attrs = [(attr::ID, Value::from(id.as_str())), (attr::BY, author.into()), (attr::MENTIONS, list(&mentions)), (attr::CREATED, now_ms().into())];
            let draft = Draft::insert(parent.id, K::Reply, attrs, content);
            let event = Event::Replied { root: root.into(), post: post.into(), reply: id.clone(), channel: field(channel, attr::NAME).to_owned(),
                author: author.into(), post_author: field(parent, attr::BY).to_owned(), mentions };
            Ok(Change::one(id, draft, event))
        })
    }

    pub fn channel(&self, root: &str, by: &str, name: &str, members: &[String]) -> Result<Vec<String>> {
        self.change(root, |dom, board| {
            require_member(dom, board, by)?;
            if name == MAIN { return fail(Errc::InvalidArgument, "Choose a private channel name; #main is already open to everyone."); }
            if !name.strip_prefix('#').is_some_and(|rest| !rest.is_empty() && !rest.contains('#') && !rest.contains(char::is_whitespace)) {
                return fail(Errc::InvalidArgument, "Use a channel name like #rtl or #uart/impl, without spaces.");
            }
            let channel = find(dom, board, K::Channel, attr::NAME, name);
            if let Some(channel) = channel { require_visible(channel, by)?; }
            let existing = channel.into_iter().flat_map(|node| strings(node, attr::MEMBERS));
            let mut known: HashSet<&str> = existing.clone().collect();
            let mut added = Vec::new();
            for id in std::iter::once(by).chain(members.iter().map(String::as_str)) {
                if known.insert(id) {
                    require_member(dom, board, id)?;
                    added.push(id.to_owned());
                }
            }
            if added.is_empty() { return Ok(Change::unchanged(added)); }
            let members = Value::List(existing.map(Value::from).chain(added.iter().map(|id| Value::from(id.as_str()))).collect());
            let draft = match channel {
                Some(node) => Draft::set(node.id, attr::MEMBERS, members),
                None => Draft::insert(board, K::Channel, [(attr::NAME, Value::from(name)), (attr::MEMBERS, members),
                    (attr::BY, by.into()), (attr::CREATED, now_ms().into())], ""),
            };
            let event = Event::Channel { root: root.into(), name: name.into(), by: by.into(), added: added.clone() };
            Ok(Change::one(added, draft, event))
        })
    }

    pub fn set_member_node(&self, root: &str, member: &str, run: &str, path: &str) -> Result<()> {
        self.change(root, |dom, board| {
            let node = require_member(dom, board, member)?;
            let mut drafts = Vec::new();
            set_changed(&mut drafts, node, attr::RUN, run);
            set_changed(&mut drafts, node, attr::NODE, path);
            if drafts.is_empty() { return Ok(Change::unchanged(())); }
            Ok(Change::batch((), drafts, Event::Status { root: root.into(), member: member.into() }))
        })
    }

    pub fn set_channel_origin(&self, root: &str, name: &str, node: &str) -> Result<()> {
        self.change(root, |dom, board| {
            let channel = require_channel(dom, board, name)?;
            if channel.str_attr(attr::ORIGIN) == Some(node) { return Ok(Change::unchanged(())); }
            Ok(Change::one((), Draft::set(channel.id, attr::ORIGIN, node),
                Event::Channel { root: root.into(), name: name.into(), by: USER.into(), added: Vec::new() }))
        })
    }

    pub fn status(&self, root: &str, member: &str, text: &str) -> Result<()> {
        self.change(root, |dom, board| {
            let node = require_member(dom, board, member)?;
            if multiline(text) { return fail(Errc::InvalidArgument, "Keep your status on one line."); }
            let draft = if text.is_empty() {
                if node.attr(attr::STATUS).is_none() { return Ok(Change::unchanged(())); }
                Draft::clear(node.id, attr::STATUS)
            } else {
                if node.str_attr(attr::STATUS) == Some(text) { return Ok(Change::unchanged(())); }
                Draft::set(node.id, attr::STATUS, text)
            };
            Ok(Change::batch((), vec![draft, Draft::set(node.id, attr::CREATED, now_ms())],
                Event::Status { root: root.into(), member: member.into() }))
        })
    }

    pub fn set_presence(&self, root: &str, member: &str, state: AutoState) -> bool {
        let mut presence = self.0.presence.locked();
        let members = match presence.get_mut(root) {
            Some(members) => members,
            None => presence.entry(root.into()).or_default(),
        };
        if let Some(current) = members.get_mut(member) {
            if *current == state { return false; }
            *current = state;
        } else {
            members.insert(member.into(), state);
        }
        self.publish(Event::Status { root: root.into(), member: member.into() });
        true
    }

    pub fn presence(&self, root: &str) -> HashMap<String, AutoState> {
        self.0.presence.locked().get(root).cloned().unwrap_or_default()
    }

    pub fn mark_read(&self, root: &str, member: &str, ids: &[String]) -> Result<()> {
        self.change(root, |dom, board| {
            let node = require_member(dom, board, member)?;
            let read = strings(node, attr::READ);
            let mut seen: HashSet<&str> = read.clone().collect();
            let mut new = Vec::new();
            for id in ids {
                if !seen.contains(id.as_str()) && item(dom, id).is_some_and(|(_, post)| visible(post_channel(dom, post), member)) {
                    seen.insert(id);
                    new.push(Value::from(id.as_str()));
                }
            }
            if new.is_empty() { return Ok(Change::unchanged(())); }
            let read = Value::List(read.filter(|id| item(dom, id).is_some()).map(Value::from).chain(new).collect());
            Ok(Change::one((), Draft::set(node.id, attr::READ, read), Event::Status { root: root.into(), member: member.into() }))
        })
    }

    pub fn index_run(&self, root: &str, run: &str, graph: &str, status: &str) -> Result<()> {
        self.change(root, |dom, board| {
            let event = || Event::Run { root: root.into(), run: run.into() };
            if let Some(node) = find(dom, board, K::Run, attr::ID, run) {
                let mut drafts = Vec::new();
                set_changed(&mut drafts, node, attr::NAME, graph);
                set_changed(&mut drafts, node, attr::STATUS, status);
                if drafts.is_empty() { return Ok(Change::unchanged(())); }
                Ok(Change::batch((), drafts, event()))
            } else {
                let draft = Draft::insert(board, K::Run, [(attr::ID, Value::from(run)), (attr::NAME, graph.into()),
                    (attr::STATUS, status.into()), (attr::CREATED, now_ms().into())], "");
                Ok(Change::one((), draft, event()))
            }
        })
    }

    pub fn legacy_runs(&self, root: &str) -> Result<Vec<(String, String, Option<String>)>> {
        self.attach(root)?.writer.with_dom(|dom| {
            let board = board_root(dom, root)?;
            Ok(dom.children_of_kind(board.id, K::Run).filter_map(|node| {
                let record = node.str_attr(attr::RECORD)?;
                Some((field(node, attr::ID).to_owned(), record.to_owned(), node.str_attr(attr::LAYOUT).map(str::to_owned)))
            }).collect())
        })
    }

    pub fn clear_legacy_run(&self, root: &str, run: &str, status: &str) -> Result<()> {
        self.change(root, |dom, board| {
            let node = find(dom, board, K::Run, attr::ID, run)
                .ok_or_else(|| Error::new(Errc::NotFound, format!("Jam run {run} wasn't found.")))?;
            let mut drafts = Vec::new();
            for name in [attr::RECORD, attr::LAYOUT] {
                if node.attr(name).is_some() { drafts.push(Draft::clear(node.id, name)); }
            }
            set_changed(&mut drafts, node, attr::STATUS, status);
            if drafts.is_empty() { return Ok(Change::unchanged(())); }
            Ok(Change::batch((), drafts,
                Event::Run { root: root.into(), run: run.into() }))
        })
    }

    pub fn approve_command(&self, root: &str, command: &str) -> Result<()> {
        self.change(root, |dom, board| {
            let approved = strings(dom.get(board).expect("board root"), attr::APPROVED);
            if approved.clone().any(|key| key == command) { return Ok(Change::unchanged(())); }
            let keys = Value::List(approved.chain(std::iter::once(command)).map(Value::from).collect());
            Ok(Change::one((), Draft::set(board, attr::APPROVED, keys), Event::Approved { root: root.into() }))
        })
    }

    pub fn set_permissions(&self, root: &str, mode: &str) -> Result<()> {
        validate_permissions(mode)?;
        self.change(root, |dom, board| {
            if dom.get(board).expect("board root").str_attr(attr::PERMISSIONS) == Some(mode) { return Ok(Change::unchanged(())); }
            Ok(Change::one((), Draft::set(board, attr::PERMISSIONS, mode), Event::Permissions { root: root.into() }))
        })
    }

    pub fn set_settings(&self, root: &str, settings: &JamOverrides) -> Result<()> {
        settings.validate()?;
        let json = if settings.is_empty() { None } else { Some(serde_json::to_string(settings)?) };
        self.change(root, |dom, board| {
            if dom.get(board).expect("board root").str_attr(attr::JAM_SETTINGS) == json.as_deref() { return Ok(Change::unchanged(())); }
            let draft = match json.as_deref() {
                Some(json) => Draft::set(board, attr::JAM_SETTINGS, json),
                None => Draft::clear(board, attr::JAM_SETTINGS),
            };
            Ok(Change::one((), draft, Event::Settings { root: root.into() }))
        })
    }

    fn attach(&self, root: &str) -> Result<Arc<Live>> {
        let mut live = self.0.live.locked();
        if let Some(board) = live.get(root) { return Ok(Arc::clone(board)); }
        let journal = self.0.store.open(root).map_err(|error| if error.code == Errc::NotFound { no_board(root) } else { error })?;
        let dom = journal.load()?;
        board_root(&dom, root)?;
        let board = self.live(root, journal, dom);
        live.insert(root.to_owned(), Arc::clone(&board));
        Ok(board)
    }

    fn live(&self, root: &str, journal: Journal, dom: Dom) -> Arc<Live> {
        let local = NodeKey([0; 32]);
        let writer = SessionWriter::new(WriterConfig { session: root.into(), owner: local, local, dom,
            persist: Box::new(Arc::new(journal)), authorize: Arc::clone(&self.0.authorize) });
        Arc::new(Live { writer, order: Mutex::default(), view: Mutex::default() })
    }

    fn change<T>(&self, root: &str, prepare: impl Fn(&Dom, NodeId) -> Result<Change<T>>) -> Result<T> {
        let live = self.attach(root)?;
        loop {
            let (seq, Change { value, write }) = live.writer.with_dom(|dom| -> Result<_> {
                Ok((dom.seq(), prepare(dom, board_root(dom, root)?.id)?))
            })?;
            let Some((drafts, event)) = write else { return Ok(value) };
            // Keep commits and broadcasts ordered even when several callers prepare at the same revision.
            let _order = live.order.locked();
            let result = match drafts {
                Drafts::One(draft) => live.writer.commit_if_revision(seq, draft).map(drop),
                Drafts::Batch(drafts) => live.writer.commit_batch_if_revision(seq, drafts),
            };
            match result {
                Ok(()) => {
                    *live.view.locked() = None;
                    self.publish(event);
                    return Ok(value);
                }
                Err(error) if error.code == Errc::Conflict && live.writer.seq() != seq => continue,
                Err(error) => return Err(error),
            }
        }
    }

    fn publish(&self, event: Event) {
        let _ = self.0.events.send(event);
        self.0.changes.send_modify(|revision| *revision = revision.wrapping_add(1));
    }
}

struct Change<T> { value: T, write: Option<(Drafts, Event)> }
enum Drafts { One(Draft), Batch(Vec<Draft>) }

impl<T> Change<T> {
    fn unchanged(value: T) -> Self { Self { value, write: None } }
    fn one(value: T, draft: Draft, event: Event) -> Self { Self { value, write: Some((Drafts::One(draft), event)) } }
    fn batch(value: T, mut drafts: Vec<Draft>, event: Event) -> Self {
        let drafts = if drafts.len() == 1 { Drafts::One(drafts.pop().expect("one draft")) } else { Drafts::Batch(drafts) };
        Self { value, write: Some((drafts, event)) }
    }
}

fn no_board(root: &str) -> Error { Error::new(Errc::NotFound, format!("No jam board for {root}; send `jammin` to create one.")) }

fn board_root<'a>(dom: &'a Dom, root: &str) -> Result<&'a Node> {
    let node = dom.root().ok_or_else(|| no_board(root))?;
    if node.kind == K::Board && node.str_attr(attr::ID) == Some(root) { Ok(node) }
    else { fail(Errc::Corrupt, format!("Open a valid jam board journal for {root}.")) }
}

fn find<'a>(dom: &'a Dom, parent: NodeId, kind: K, attr: &str, key: &str) -> Option<&'a Node> {
    dom.children_of_kind(parent, kind).find(|node| node.str_attr(attr) == Some(key))
}

fn require_member<'a>(dom: &'a Dom, board: NodeId, id: &str) -> Result<&'a Node> {
    find(dom, board, K::Member, attr::SESSION, id).ok_or_else(|| Error::new(Errc::NotFound, format!("Use a jam member ID; {id} hasn't joined this board.")))
}

fn require_channel<'a>(dom: &'a Dom, board: NodeId, name: &str) -> Result<&'a Node> {
    find(dom, board, K::Channel, attr::NAME, name).ok_or_else(|| Error::new(Errc::NotFound, format!("Choose an existing channel or create {name} first.")))
}

fn visible(channel: &Node, viewer: &str) -> bool {
    viewer == USER || channel.attr(attr::MEMBERS).is_none_or(|members| members.str_items().any(|id| id == viewer))
}

fn require_visible(channel: &Node, viewer: &str) -> Result<()> {
    if visible(channel, viewer) { Ok(()) }
    else { fail(Errc::PermissionDenied, format!("Ask a member of {} to add you first.", field(channel, attr::NAME))) }
}

fn item<'a>(dom: &'a Dom, id: &str) -> Option<(&'a Node, &'a Node)> {
    let kind = match id.as_bytes().first()? { b'p' => K::Post, b'r' => K::Reply, _ => return None };
    let node = dom.get(NodeId(number(id)?))?;
    if node.kind != kind || node.str_attr(attr::ID) != Some(id) { return None; }
    let post = if kind == K::Post { node } else { dom.get(node.parent)? };
    Some((node, post))
}

fn require_item<'a>(dom: &'a Dom, id: &str) -> Result<(&'a Node, &'a Node)> {
    item(dom, id).ok_or_else(|| Error::new(Errc::NotFound, format!("Use an existing post or reply ID; {id} wasn't found.")))
}

fn post_channel<'a>(dom: &'a Dom, post: &Node) -> &'a Node { dom.get(post.parent).expect("a post belongs to a channel") }

fn new_member(board: NodeId, member: &str, label: &str, now: i64) -> Draft {
    Draft::insert(board, K::Member, [(attr::SESSION, Value::from(member)), (attr::NAME, label.into()), (attr::CREATED, now.into())], "")
}

fn set_changed(drafts: &mut Vec<Draft>, node: &Node, name: &str, value: &str) {
    if node.str_attr(name) != Some(value) { drafts.push(Draft::set(node.id, name, value)); }
}

fn list(names: &[String]) -> Value { Value::List(names.iter().map(|name| Value::from(name.as_str())).collect()) }

fn validate_label(label: &str) -> Result<()> {
    if label.is_empty() || !label.bytes().all(label_byte) {
        return fail(Errc::InvalidArgument, "Choose an @label using letters, digits, dots, underscores, slashes, brackets, @, or hyphens.");
    }
    Ok(())
}

fn multiline(text: &str) -> bool { text.contains(['\r', '\n', '\u{0085}', '\u{2028}', '\u{2029}']) }

fn check_title(title: &str) -> Result<()> {
    if multiline(title) || title.trim().is_empty() || title.chars().nth(TITLE_MAX).is_some() {
        return fail(Errc::InvalidArgument, format!("Write a nonempty title on one line, at most {TITLE_MAX} characters."));
    }
    Ok(())
}

fn check_content(content: &str) -> Result<()> {
    if content.len() > CONTENT_MAX { return fail(Errc::InvalidArgument, format!("Shorten the content to at most {CONTENT_MAX} bytes.")); }
    Ok(())
}

fn post_mentions(title: &str, content: &str) -> Vec<String> {
    let mut labels = mentions(title);
    add_mentions(content, &mut labels);
    labels
}

#[cfg(test)]
#[test]
fn legacy_runs_are_inactive_until_migrated_and_cleared() {
    let dir = tempfile::tempdir().unwrap();
    let boards = Boards::open(dir.path()).unwrap();
    let root = "lead";
    boards.create(root, root, "ask").unwrap();
    let record = r#"{"status":"running"}"#;
    let layout = r#"{"review":[2.5,1]}"#;
    boards.change(root, |_, board| {
        let draft = Draft::insert(board, K::Run, [(attr::ID, Value::from("legacy")), (attr::NAME, "top".into()),
            (attr::RECORD, record.into()), (attr::LAYOUT, layout.into())], "");
        Ok(Change::one((), draft, Event::Run { root: root.into(), run: "legacy".into() }))
    }).unwrap();
    assert!(boards.load(root).unwrap().live_run().is_none());
    assert_eq!(boards.legacy_runs(root).unwrap(), [("legacy".to_owned(), record.to_owned(), Some(layout.to_owned()))]);

    boards.clear_legacy_run(root, "legacy", "paused").unwrap();
    drop(boards);
    let boards = Boards::open(dir.path()).unwrap();
    assert!(boards.legacy_runs(root).unwrap().is_empty());
    assert_eq!(boards.load(root).unwrap().live_run().unwrap().status, "paused");
    boards.attach(root).unwrap().writer.with_dom(|dom| {
        let node = find(dom, board_root(dom, root).unwrap().id, K::Run, attr::ID, "legacy").unwrap();
        assert!(node.attr(attr::LAYOUT).is_none());
    });
    let changes = boards.changes();
    boards.clear_legacy_run(root, "legacy", "paused").unwrap();
    assert!(!changes.has_changed().unwrap());
}
