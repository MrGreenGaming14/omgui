#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

use iced::Font;
use omgui::app::App;

fn main() -> ExitCode {
    let subcommand = std::env::args().nth(1);
    if matches!(subcommand.as_deref(), Some("omp-bridge" | "mcp-bridge")) {
        return match tokio::runtime::Runtime::new() {
            Ok(runtime) if subcommand.as_deref() == Some("mcp-bridge") => match runtime.block_on(omgui_mcp::run_loa_bridge()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => { eprintln!("mcp-bridge: {error}"); ExitCode::FAILURE }
            },
            Ok(runtime) => runtime.block_on(omgui_mcp::bridge::run_cli(std::env::args().skip(2))),
            Err(error) => {
                eprintln!("bridge: can't start the async runtime: {error}");
                ExitCode::FAILURE
            }
        };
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
