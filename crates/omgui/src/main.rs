#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

use iced::Font;
use omgui::app::App;
use omgui_util::workload;
#[cfg(windows)]
use omgui::shell::tray::{primary, report_launch, Launch};
use tracing_subscriber::filter::LevelFilter;

fn main() -> ExitCode {
    #[cfg(target_os = "linux")]
    if let Err(error) = omgui_surfaces::browser::bootstrap_chromium() {
        eprintln!("cannot start Chromium: {error}");
        return ExitCode::FAILURE;
    }
    let subcommand = std::env::args_os().nth(1);
    let subcommand = subcommand.as_deref().and_then(std::ffi::OsStr::to_str);
    #[cfg(target_os = "linux")]
    if subcommand == Some("--pty-bootstrap") {
        let error = terminal_bootstrap(std::env::args_os().skip(2));
        eprintln!("cannot start shell: {error}");
        return ExitCode::FAILURE;
    }
    if matches!(subcommand, Some("omp-bridge" | "mcp-bridge")) {
        return match tokio::runtime::Runtime::new() {
            Ok(runtime) if subcommand == Some("mcp-bridge") => match runtime.block_on(omgui_mcp::run_loa_bridge()) {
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
    if let Some(code) = hand_off() {
        return code;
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
    let protection = workload::init();
    #[cfg(target_os = "linux")]
    if let workload::Protection::Unavailable(reason) = protection {
        tracing::warn!("workload protection unavailable: {reason}");
    }
    #[cfg(not(target_os = "linux"))]
    let _ = protection;
    let result = iced::daemon(App::boot, App::update, App::view_window)
        .title(App::title)
        .theme(|app: &App, _| app.theme())
        .subscription(App::subscription)
        .default_font(Font::with_name("Noto Sans"))
        .run();
    workload::shutdown();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(target_os = "linux")]
fn terminal_bootstrap(mut args: impl Iterator<Item = std::ffi::OsString>) -> std::io::Error {
    use std::io;
    use std::os::unix::{net::UnixDatagram, process::CommandExt};
    use std::path::Path;

    let (Some(procs), Some(socket), Some(program), Some(argv0)) = (args.next(), args.next(), args.next(), args.next()) else {
        return io::Error::new(io::ErrorKind::InvalidInput, "invalid terminal bootstrap arguments");
    };
    let entry = (|| {
        let handshake = UnixDatagram::unbound()?;
        handshake.connect(socket)?;
        let joined = workload::join_terminal(Path::new(&procs));
        match &joined {
            Ok(()) => handshake.send(b"+")?,
            Err(error) => handshake.send(error.to_string().as_bytes())?,
        };
        joined
    })();
    if let Err(error) = entry { return error; }
    std::process::Command::new(program).arg0(argv0).args(args).exec()
}

/// Starts the newer app build the updater swapped in, passing the arguments through. Returns
/// the exit code when this process should end; `None` keeps running this build.
fn hand_off() -> Option<ExitCode> {
    if std::env::var_os(omgui_updater::HANDOFF_ENV).is_some() {
        return None;
    }
    let running = semver::Version::parse(env!("CARGO_PKG_VERSION")).ok()?;
    let root = omgui_util::fs::data_dir("omgui")?.join("updates");
    let exe = omgui_updater::app_handoff(&root, &running)?;
    let mut command = std::process::Command::new(&exe);
    command.args(std::env::args_os().skip(1)).env(omgui_updater::HANDOFF_ENV, "1");
    #[cfg(unix)]
    let error = std::os::unix::process::CommandExt::exec(&mut command);
    #[cfg(not(unix))]
    let error = match command.spawn() {
        Ok(_) => return Some(ExitCode::SUCCESS),
        Err(error) => error,
    };
    eprintln!("can't start the updated build {}: {error}; running {running}", exe.display());
    None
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
