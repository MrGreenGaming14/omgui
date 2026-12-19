use std::env;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use super::{Root, inspect_root, sandbox, search_root};
use crate::{
    ProjectFiles, SearchResult, UNAVAILABLE, valid_path, valid_search_query,
};

const HELPER: &str = "omgui-files";
const HELPER_ENV: &str = "OMGUI_FILES_HELPER";

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum Request {
    Inspect { root: String, segments: Vec<String>, read: bool },
    Search { root: String, query: String },
}

impl Request {
    fn is_valid(&self) -> bool {
        match self {
            Request::Inspect { segments, read, .. } => valid_path(segments, *read),
            Request::Search { query, .. } => valid_search_query(query),
        }
    }
}

pub fn inspect(root: &Path, segments: &[String], read: bool) -> Option<String> {
    if !valid_path(segments, read) {
        return None;
    }
    let Some(root) = root.to_str() else { return Some(UNAVAILABLE.to_owned()) };
    Some(run(&Request::Inspect { root: root.to_owned(), segments: segments.to_vec(), read }))
}

pub fn search(root: &Path, query: &str) -> Option<String> {
    if !valid_search_query(query) {
        return None;
    }
    let Some(root) = root.to_str() else { return Some(UNAVAILABLE.to_owned()) };
    Some(run(&Request::Search { root: root.to_owned(), query: query.to_owned() }))
}

fn run(request: &Request) -> String {
    ask(request).unwrap_or_else(|_| UNAVAILABLE.to_owned())
}

pub(super) fn helper_path() -> io::Result<PathBuf> {
    match env::var_os(HELPER_ENV).map(PathBuf::from) {
        Some(path) if path.is_absolute() => Ok(path),
        Some(_) => Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{HELPER_ENV} must be absolute"))),
        None => Ok(env::current_exe()?.with_file_name(HELPER)),
    }
}

fn ask(request: &Request) -> io::Result<String> {
    let mut child = Command::new(helper_path()?).env_clear().stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let written = serde_json::to_writer(&mut stdin, request).map_err(io::Error::from);
    drop(stdin);
    let output = child.wait_with_output()?;
    written?;
    if !output.status.success() {
        return Err(io::Error::other(format!("{HELPER} exited with {}", output.status)));
    }
    let response = String::from_utf8(output.stdout).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    let complete = match request {
        Request::Inspect { .. } => serde_json::from_str::<ProjectFiles>(&response).is_ok(),
        Request::Search { .. } => serde_json::from_str::<SearchResult>(&response).is_ok(),
    };
    if complete { Ok(response) } else { Err(io::ErrorKind::InvalidData.into()) }
}

pub fn serve() -> io::Result<()> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let request: Request = serde_json::from_str(&input).map_err(io::Error::from)?;
    if !request.is_valid() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let (Request::Inspect { root, .. } | Request::Search { root, .. }) = &request;
    let root = match Root::open(Path::new(root)) {
        Ok(root) => root,
        Err(_) => return io::stdout().write_all(UNAVAILABLE.as_bytes()),
    };
    sandbox::confine(&root.canonical_path()?)?;
    let response = match request {
        Request::Inspect { segments, read, .. } => inspect_root(&root, &segments, read),
        Request::Search { query, .. } => search_root(&root, &query),
    };
    io::stdout().write_all(response.as_bytes())
}
