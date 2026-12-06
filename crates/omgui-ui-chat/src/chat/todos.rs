use iced::widget::{button, column, container, row, scrollable, text};
use iced::{Alignment, Element, Fill, Length};
use omgui_core::{Node, TodoState, attr};
use omgui_ui_core::app::Message;
use omgui_ui_kit::icons::{Icon, tinted};
use omgui_ui_kit::style::{self, ButtonKind, Surface, Tone};
use omgui_ui_kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, sp, width};
use omgui_ui_kit::widgets::{label, scrollbar_width};

fn state(node: &Node) -> TodoState {
    node.str_attr(attr::STATE).and_then(TodoState::parse).unwrap_or(TodoState::Pending)
}

pub(super) fn view<'a>(tasks: &[&'a Node], open: bool, toggle: impl FnOnce() -> Message) -> Option<Element<'a, Message>> {
    if tasks.is_empty() { return None }
    let (mut done, mut active, mut pending, mut blocked) = (0, None, None, None);
    for &task in tasks {
        match state(task) {
            TodoState::Done => done += 1,
            TodoState::InProgress => { active.get_or_insert(task); }
            TodoState::Pending => { pending.get_or_insert(task); }
            TodoState::Blocked => { blocked.get_or_insert(task); }
            TodoState::Cancelled => {}
        }
    }
    let summary = active.or(pending).or(blocked).map_or_else(
        || if done == tasks.len() { "All done" } else { "No open items" },
        |task| task.text.lines().next().unwrap_or_default(),
    );
    let summary_tone = if active.is_none() && pending.is_none() && blocked.is_some() { Tone::Warn } else { Tone::Normal };
    let head = row![
        tinted(if open { Icon::ChevronDown } else { Icon::ChevronRight }, T::Caption, Tone::Muted),
        label("Todos", T::Label, Tone::Muted).wrapping(text::Wrapping::None),
        container(label(summary, T::Caption, summary_tone).wrapping(text::Wrapping::None)).width(Fill).clip(true),
        label(format!("{done}/{} done", tasks.len()), T::Caption, Tone::Muted).wrapping(text::Wrapping::None),
    ].spacing(sp(Sp::S)).align_y(Alignment::Center);
    let head = button(head).width(Fill).style(style::button(ButtonKind::Row { selected: false }))
        .padding(style::button_padding(ButtonKind::Row { selected: false }, [sp(Sp::Xs), sp(Sp::S)])).on_press(toggle());
    Some(container(column![head, open.then(|| details(tasks))]).width(Fill).style(style::container(Surface::Well)).into())
}

fn details<'a>(tasks: &[&'a Node]) -> Element<'a, Message> {
    let mut groups: Vec<(Option<&str>, Vec<&Node>)> = Vec::new();
    for &task in tasks {
        let phase = task.str_attr(attr::PHASE).map(str::trim).filter(|p| !p.is_empty());
        if let Some((_, group)) = groups.iter_mut().find(|(name, _)| *name == phase) {
            group.push(task);
        } else {
            groups.push((phase, vec![task]));
        }
    }
    let has_phases = groups.iter().any(|(phase, _)| phase.is_some());
    let list = column(groups.into_iter().map(|(phase, tasks)| {
        let heading = has_phases.then(|| label(phase.unwrap_or("Other tasks"), T::Label, Tone::Muted));
        column![heading, column(tasks.into_iter().map(task_row)).spacing(sp(Sp::Xs))].spacing(sp(Sp::Xs)).into()
    })).spacing(sp(Sp::S)).padding([sp(Sp::Xs), sp(Sp::S)]);
    let bar = scrollable::Scrollbar::new().width(scrollbar_width()).scroller_width(scrollbar_width()).spacing(sp(Sp::Xs));
    container(scrollable(list).width(Fill).height(Length::Shrink).direction(scrollable::Direction::Vertical(bar)).style(style::scrollbar_iced))
        .max_height(width(LayoutRole::TodosHeight)).into()
}

fn task_row(task: &Node) -> Element<'_, Message> {
    let (status, tone) = match state(task) {
        TodoState::Pending => ("Pending", Tone::Muted),
        TodoState::InProgress => ("In progress", Tone::Accent),
        TodoState::Blocked => ("Blocked", Tone::Warn),
        TodoState::Done => ("Done", Tone::Ok),
        TodoState::Cancelled => ("Cancelled", Tone::Muted),
    };
    row![label(task.text.as_str(), T::Caption, Tone::Normal).width(Fill), label(status, T::Caption, tone).wrapping(text::Wrapping::None)]
        .spacing(sp(Sp::S)).into()
}
