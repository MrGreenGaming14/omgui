use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::Arc;

use omgui_bus::SessionId;
use omgui_contracts_harness::Prompt;
use omgui_jam::{USER, board::{Event, Unread}};

use super::{interop, root_of, runner, Runtime, Effects};
use crate::delegation::sessions;

#[derive(Default)]
pub(super) struct Queue {
    pending: HashMap<String, Pending>,
    steering: HashSet<SessionId>,
}

struct Pending { root: String, pings: Vec<Arc<String>>, urgent: bool, capacity_blocked: bool }

pub(crate) fn event(app: &mut Runtime, event: Event) -> Effects {
    let (root, author, channel, mentions, post, reply, direct) = match event {
        Event::Posted { root, post, channel, author, mentions } if !mentions.is_empty() => (root, author, channel, mentions, Some(post), None, Vec::new()),
        Event::Replied { root, post, reply, channel, author, post_author, mentions } => (root, author, channel, mentions, Some(post), Some(reply), vec![post_author]),
        Event::Channel { root, name, by, added } => (root, by, name, Vec::new(), None, None, added),
        _ => return Effects::none(),
    };
    let Ok(board) = app.services.boards.load(&root) else { return Effects::none() };
    let mut seen = HashSet::new();
    let channel_add = post.is_none().then_some(channel.as_str());
    let targets: Vec<_> = direct.iter().map(String::as_str).chain(mentions.iter().filter_map(|label| board.by_label(label).map(|member| member.id.as_str())))
        .filter(|&id| id != USER && id != author && board.can_see(id, &channel) && seen.insert(id)
            && !runner::suppress_ping(app, id, channel_add)).collect();
    if targets.is_empty() { return Effects::none(); }
    let label = board.label(&author);
    let notice = if let Some(post) = post {
        let Some(thread) = board.post(&post) else { return Effects::none() };
        if let Some(reply) = reply {
            format!("{channel} {post}/{reply} @{} replied: {}", label, thread.title)
        } else {
            format!("{channel} {post} @{} mentioned you: {}", label, thread.title)
        }
    } else { format!("@{label} added you to {channel}.") };
    let notice = Arc::new(notice);
    let queue = &mut app.state.jam.pings.pending;
    for &id in &targets {
        let pending = queue.entry(id.to_owned()).or_insert_with(|| Pending { root: root.clone(), pings: Vec::new(), urgent: false, capacity_blocked: false });
        if pending.root != root {
            pending.root.clone_from(&root);
            pending.capacity_blocked = false;
            pending.urgent = false;
            pending.pings.clear();
        }
        pending.pings.push(Arc::clone(&notice));
        pending.urgent |= channel_add.is_none();
    }
    Effects::batch(targets.into_iter().map(|id| release(app, &SessionId::from(id))))
}

pub(super) fn discard(app: &mut Runtime, member: &str) { app.state.jam.pings.pending.remove(member); }

pub(super) fn release(app: &mut Runtime, id: &SessionId) -> Effects {
    let member = id.as_str();
    let queue = &app.state.jam.pings;
    let Some(pending) = queue.pending.get(member) else { return Effects::none() };
    if queue.steering.contains(id) { return Effects::none(); }
    if runner::suppress_ping(app, member, None) {
        discard(app, member);
        return Effects::none();
    }
    let Some(session) = app.sessions().get(member) else { return Effects::none() };
    if session.live_harness().is_none() { return Effects::none(); }
    if root_of(app, member).as_deref() != Some(pending.root.as_str()) {
        discard(app, member);
        return Effects::none();
    }
    if session.busy() || session.with_journal(sessions::dom_busy) {
        if member != pending.root || !pending.urgent || !sessions::steerable(app, Some(id)) || sessions::notice_blocked(app, id) {
            return Effects::none();
        }
        let queue = &mut app.state.jam.pings;
        let pending = queue.pending.remove(member).expect("pending pings");
        // Keep newer pings queued until we know whether this batch needs to go back in front.
        queue.steering.insert(id.clone());
        return sessions::steer_notice(id.clone(), pending.prompt(), move |app, id, rejected| {
            let queue = &mut app.state.jam.pings;
            queue.steering.remove(id);
            if rejected { queue.requeue_rejected(id.as_str(), pending); }
            release(app, id)
        });
    }
    let sender = match sessions::reserve_notice(app, id) {
        Ok(sender) => sender,
        Err(wait) => return wait,
    };
    let reserved = interop::reserve_turn(app, member).is_ok();
    let queue = &mut app.state.jam.pings.pending;
    if !reserved {
        queue.get_mut(member).expect("pending pings").capacity_blocked = true;
        return Effects::none();
    }
    let pending = queue.remove(member).expect("pending pings");
    let mut prompt = pending.prompt();
    attach_context(app, member, &mut prompt);
    sessions::send_notice(app, id.clone(), prompt, sender)
}

impl Pending {
    fn prompt(&self) -> Prompt {
        let mut text = String::from("Jam board pings:");
        for ping in &self.pings { let _ = write!(text, "\n- {ping}"); }
        Prompt { text, by: "jam".into(), ..Default::default() }
    }
}

impl Queue {
    fn requeue_rejected(&mut self, member: &str, mut rejected: Pending) {
        if let Some(newer) = self.pending.get_mut(member) {
            if newer.root == rejected.root {
                rejected.pings.append(&mut newer.pings);
                newer.pings = rejected.pings;
            }
        } else {
            rejected.urgent = false;
            rejected.capacity_blocked = false;
            self.pending.insert(member.to_owned(), rejected);
        }
    }
}

pub(crate) fn release_blocked(app: &mut Runtime, skip: &SessionId) -> Effects {
    let blocked: Vec<_> = app.state.jam.pings.pending.iter().filter(|(member, pending)| pending.capacity_blocked && member.as_str() != skip.as_str())
        .map(|(member, _)| SessionId::from(member.as_str())).collect();
    Effects::batch(blocked.into_iter().map(|id| release(app, &id)))
}

pub fn attach_context(app: &mut Runtime, member: &str, prompt: &mut Prompt) {
    // Root notices pass through prepare_send; delegated notices attach context here.
    if !app.sessions().get(member).is_some_and(|session| session.is_delegated()) { return; }
    let Some(root) = root_of(app, member) else { return };
    if super::board::join(app, &root, member).is_err() { return; }
    if let Ok(board) = app.services.boards.load(&root)
        && let Ok(effective) = runner::effective_settings(app, &root, &board)
    {
        let unread = board.unread(member);
        if unread.is_empty() { return; }
        let context = prompt.context.get_or_insert_with(String::new);
        if !context.is_empty() { context.push_str("\n\n"); }
        digest(context, &unread, effective.jam.digest_items);
    }
}

pub(super) fn digest(text: &mut String, unread: &[Unread], max_items: usize) {
    if unread.is_empty() { return; }
    let _ = write!(text, "Board: {} unread", unread.len());
    for item in unread.iter().take(max_items) {
        let _ = write!(text, "\n- {} {}", item.channel, item.post);
        if let Some(reply) = &item.reply { let _ = write!(text, "/{reply}"); }
        let _ = write!(text, " @{}: {}", item.author, item.title);
        if item.mentions_me { text.push_str(" [mentions you]"); }
    }
    if unread.len() > max_items { let _ = write!(text, "\n+{} more", unread.len() - max_items); }
}

#[cfg(test)]
mod tests;
