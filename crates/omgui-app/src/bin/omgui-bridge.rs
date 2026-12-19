fn main() -> std::process::ExitCode {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_default();
    omgui_mcp::run_bridge_command(&command, args, omgui_app::bridge::run_cli)
}
