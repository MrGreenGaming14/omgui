use std::process::ExitCode;

#[cfg(target_os = "macos")]
pub(super) fn run() -> ExitCode {
    match omgui_project_files::helper::serve() {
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
