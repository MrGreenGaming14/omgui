#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

use iced::Font;
use omgui::app::App;

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some("omp-bridge") {
        return match tokio::runtime::Runtime::new() {
            Ok(runtime) => runtime.block_on(omgui_mcp::bridge::run_cli(std::env::args().skip(2))),
            Err(error) => {
                eprintln!("omp-bridge: can't start the async runtime: {error}");
                ExitCode::FAILURE
            }
        };
    }
    #[cfg(windows)]
    match omgui::shell::tray::primary() {
        Ok(true) => {}
        Ok(false) => return ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Can't start OMGUI: {error}");
            return ExitCode::FAILURE;
        }
    }
    let result = iced::daemon(App::boot, App::update, App::view_window)
        .title(App::title)
        .theme(|app: &App, _| app.theme())
        .subscription(App::subscription)
        .default_font(Font::with_name("Noto Sans"))
        .run();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
