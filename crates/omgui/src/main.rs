#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

use iced::Font;
use omgui::app::App;
#[cfg(windows)]
use omgui::shell::tray::{primary, report_launch, Launch};
use tracing_subscriber::filter::LevelFilter;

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
    let _instance = match primary() {
        Ok(Launch::Primary(instance)) => instance,
        Ok(Launch::Handled) => return ExitCode::SUCCESS,
        Ok(Launch::Unresponsive) => {
            report_launch("OMGUI is already running but didn't respond. Try again, or end it in Task Manager.");
            return ExitCode::FAILURE;
        }
        Err(error) => {
            report_launch(&format!("Can't start OMGUI: {error}"));
            return ExitCode::FAILURE;
        }
    };
    log_to_file();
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

fn log_to_file() {
    let Some(dir) = omgui_util::fs::data_dir("omgui").map(|dir| dir.join("logs")) else { return };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let (path, backup) = (dir.join("omgui.log"), dir.join("omgui.1.log"));
    let _ = std::fs::rename(&path, backup);
    let Ok(file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) else { return };
    let level = if std::env::var("OMGUI_LOG").is_ok_and(|value| value.eq_ignore_ascii_case("debug")) { LevelFilter::DEBUG } else { LevelFilter::INFO };
    let _ = tracing_subscriber::fmt().with_writer(std::sync::Mutex::new(file)).with_max_level(level).try_init();
}
