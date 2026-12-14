//! macOS helper that serves one project file request inside a Seatbelt sandbox.

use std::process::ExitCode;

#[cfg(target_os = "macos")]
fn main() -> ExitCode {
    match omgui_project_files::helper::serve() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("omgui-files: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn main() -> ExitCode {
    eprintln!("omgui-files is only used on macOS");
    ExitCode::FAILURE
}
