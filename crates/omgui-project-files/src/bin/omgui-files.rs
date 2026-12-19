#[path = "../platform/cli.rs"]
mod platform;

fn main() -> std::process::ExitCode {
    platform::run()
}
