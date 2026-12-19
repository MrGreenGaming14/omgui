use std::process::ExitCode;

#[cfg(target_os = "macos")]
pub(super) fn run() -> ExitCode {
    let served = if std::env::args_os().nth(1).is_some_and(|mode| mode == "--diff") {
        omgui_project_files::diff::serve()
    } else {
        omgui_project_files::helper::serve()
    };
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("omgui-files: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn run() -> ExitCode {
    eprintln!("omgui-files is only used on macOS");
    ExitCode::FAILURE
}
