use iced::Task;
use omgui_jam::run::Status;
use omgui_ui_core::app::{App, Message};

pub fn status(app: &App, root: &str, run: &str, path: &str) -> Option<Status> {
    app.services.application.jam_program_status(root, run, path)
}

pub fn approve(app: &mut App, root: &str, run: &str, path: &str, allow: bool, reviewed: Option<&str>) -> Task<Message> {
    app.services.application.approve_jam_program(root, run, path, allow, reviewed);
    Task::none()
}
