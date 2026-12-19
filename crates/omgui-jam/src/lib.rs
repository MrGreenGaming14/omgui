pub mod settings;
pub mod extension;
mod platform;
pub mod board;
pub mod folder;
pub mod graph;
pub mod run;

pub const USER: &str = "user";
pub const MAIN: &str = "#main";

fn store_path(dir: std::path::PathBuf) -> omgui_util_api::error::Result<std::path::PathBuf> {
    use omgui_util_api::error::Context;
    let dir = std::path::absolute(&dir).with_context(|| dir.display())?;
    let mut parent = dir.as_path();
    loop {
        match parent.canonicalize() {
            Ok(mut path) => {
                if !path.is_dir() { return Err(std::io::Error::from(std::io::ErrorKind::NotADirectory)).with_context(|| path.display()); }
                if parent != dir { path.push(dir.strip_prefix(parent).unwrap()); }
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                parent = parent.parent().ok_or(error).with_context(|| dir.display())?;
            }
            Err(error) => return Err(error).with_context(|| dir.display()),
        }
    }
}
