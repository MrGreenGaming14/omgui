use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};

use iced::widget::{column, container, keyed_column, markdown, row, scrollable, text_editor, text_input};
use iced::{Element, Fill};
use omgui_jam::board::{Board, Post};
use omgui_jam::USER;
use omgui_ui_core::app::Message;
use omgui_ui_kit::style::{self, ButtonKind as B, Tone};
use omgui_ui_kit::text::format_clock;
use omgui_ui_kit::theme::{SpaceRole as S, TextRole as T, sp, text_size, tokens};
use omgui_ui_kit::widgets::{self as w, Tab};

use super::{Action, BoardUi, DraftKey, Page, runs};

pub(crate) fn empty(text: &str) -> Element<'_, Message> {
    container(w::label(text, T::Body, Tone::Muted)).padding(sp(S::M)).into()
}

pub(crate) fn view<'a>(ui: &'a BoardUi, board: &'a Board) -> Element<'a, Action> {
    let tab = |label, page| Tab { label, icon: None, active: ui.page == page, on: Action::Page(page), id: None, trailing: None };
    let tabs = w::tab_scroll(w::tab_strip(board.channels.iter().map(|c| tab(&c.name, Page::Channel(c.name.clone()))).chain([tab("Runs", Page::Runs)])));
    let body = match &ui.page {
        Page::Channel(channel) => channel_view(ui, board, channel),
        Page::Runs => runs::view(board, &ui.runs),
    };
    column![tabs, scrollable(container(body).padding(sp(S::M))).height(Fill)].height(Fill).into()
}

fn channel_view<'a>(ui: &'a BoardUi, board: &'a Board, channel: &'a str) -> Element<'a, Action> {
    let status = column(board.members.iter().map(|member| {
        let mut line = format!("@{}", member.label);
        for value in member.state.map(|state| state.as_str()).into_iter().chain(member.status.as_deref()) {
            line.push_str(" · ");
            line.push_str(value);
        }
        w::label(line, T::Caption, Tone::Muted).into()
    })).spacing(sp(S::Xs));
    let filters = row![
        w::check(ui.unread_only, "Unread", Action::Unread),
        w::check(ui.mentions_only, "Mentions me", Action::Mentions),
    ].spacing(sp(S::M));
    let user = board.label(USER);
    let mentions_user = |post: &Post| post.mentions.iter().chain(post.replies.iter().flat_map(|r| &r.mentions)).any(|label| label == user);
    let mut posts = board.posts.iter().rev().filter(|p| p.channel == channel)
        .filter(|p| (!ui.unread_only || ui.unread_posts.contains(&p.id) || ui.opened_unread.contains(&p.id)) && (!ui.mentions_only || mentions_user(p))).peekable();
    let empty = posts.peek().is_none().then(|| w::label("No matching posts", T::Body, Tone::Muted));
    let keys = BuildHasherDefault::<DefaultHasher>::default();
    let posts = keyed_column(posts.map(|post| (keys.hash_one(&post.id), post_view(ui, board, post)))).spacing(sp(S::M)).width(Fill);
    column![w::card(status).width(Fill), w::card(form(ui, DraftKey::Post(channel.to_owned()), Some("Post title"), "Post", None)).width(Fill), filters, empty, posts]
        .spacing(sp(S::M)).width(Fill).into()
}

fn post_view<'a>(ui: &'a BoardUi, board: &'a Board, post: &'a Post) -> Element<'a, Action> {
    let unread = if ui.unread_posts.contains(&post.id) { "Unread · " } else { "" };
    let count = post.replies.len();
    let noun = if count == 1 { "reply" } else { "replies" };
    let mut heading = format!("{unread}{} · @{} · {count} {noun}", post.title, board.label(&post.author));
    if let Some(clock) = post.replies.last().and_then(|reply| format_clock(reply.created)) {
        heading.push_str(" · ");
        heading.push_str(&clock);
    }
    w::card(w::collapsible(heading, ui.open.contains(&post.id), Action::Toggle(post.id.clone()), || {
        let replies = column(post.replies.iter().map(|reply| {
            let mut meta = format!("@{}", board.label(&reply.author));
            if let Some(clock) = format_clock(reply.created) { meta.push_str(" · "); meta.push_str(&clock); }
            column![w::label(meta, T::Caption, Tone::Muted), body(ui, &reply.id, &reply.author, false)].spacing(sp(S::Xs)).into()
        })).spacing(sp(S::M));
        column![body(ui, &post.id, &post.author, true), container(replies).padding(iced::Padding::ZERO.left(sp(S::M))),
            form(ui, DraftKey::Reply(post.id.clone()), None, "Reply", None)]
            .spacing(sp(S::M)).width(Fill).into()
    })).width(Fill).into()
}

fn body<'a>(ui: &'a BoardUi, id: &str, author: &str, post: bool) -> Element<'a, Action> {
    let key = DraftKey::Edit(id.to_owned());
    if ui.drafts.contains_key(&key) {
        return form(ui, key, post.then_some("Post title"), "Save", Some(Action::CancelEdit(id.to_owned())));
    }
    let buttons = if ui.deleting.as_deref() == Some(id) {
        row![w::label(if post { "Delete this post and its replies?" } else { "Delete this reply?" }, T::Label, Tone::Normal),
            w::text_button("Delete", B::Danger, Some(Action::Delete(id.to_owned()))),
            w::text_button("Keep", B::Ghost, Some(Action::ConfirmDelete(None)))]
    } else {
        row![].push((author == USER).then(|| w::text_button("Edit", B::Ghost, Some(Action::BeginEdit(id.to_owned())))))
            .push(w::text_button("Delete", B::Ghost, Some(Action::ConfirmDelete(Some(id.to_owned())))))
    }.spacing(sp(S::Xs));
    let prose = ui.prose.get(id).map(|(_, items)| markdown::view(items, style::markdown(&tokens())).map(Action::Link));
    column![prose, buttons].spacing(sp(S::Xs)).into()
}

fn form<'a>(ui: &'a BoardUi, key: DraftKey, title: Option<&'static str>, send: &'static str, cancel: Option<Action>) -> Element<'a, Action> {
    let draft = ui.draft(&key);
    let title = title.map(|placeholder| {
        let key = key.clone();
        text_input(placeholder, &draft.title).on_input(move |title| Action::Title(key.clone(), title))
            .style(style::input).size(text_size(T::Body)).font(tokens().font(T::Body)).padding(sp(S::S))
    });
    let edit_key = key.clone();
    let placeholder = match key { DraftKey::Reply(_) => "Write a reply… (Markdown, @mentions)", _ => "Write in Markdown; use @name to mention someone" };
    let editor = text_editor(&draft.content).placeholder(placeholder).on_action(move |action| Action::Body(edit_key.clone(), action))
        .min_height(sp(S::Xl)).style(style::editor).size(text_size(T::Body)).font(tokens().font(T::Body));
    let ready = if title.is_some() { !draft.title.trim().is_empty() }
        else { cancel.is_some() || draft.content.lines().any(|line| !line.text.trim().is_empty()) };
    let send = w::text_button(send, B::Secondary, ready.then_some(Action::Submit(key)));
    let actions = row![send].push(cancel.map(|cancel| w::text_button("Cancel", B::Ghost, Some(cancel)))).spacing(sp(S::Xs));
    column![title, editor, actions].spacing(sp(S::Xs)).into()
}
