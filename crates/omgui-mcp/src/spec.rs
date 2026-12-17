use std::collections::BTreeMap;

use omgui_contracts_account::McpTransport;
use omgui_util::error::fail;
use omgui_util_api::error::{Errc, Error, Result};

const EMPTY: &str = "the command line is empty";

fn invalid(msg: String) -> Error {
    omgui_util::error::err(Errc::InvalidArgument, msg)
}

fn bad_header(header: &str) -> Error {
    invalid(format!("`{header}` isn't a valid HTTP header"))
}

const RESERVED_HEADERS: &[&str] = &["accept", "mcp-session-id", "last-event-id", "mcp-protocol-version"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerSpec {
    pub name: String,
    pub enabled: bool,
    pub transport: McpTransport,
}

impl ServerSpec {
    pub fn new(name: impl Into<String>, transport: McpTransport) -> Result<Self> {
        let spec = Self { name: name.into(), enabled: true, transport };
        spec.validate()?;
        Ok(spec)
    }

    pub fn validate(&self) -> Result<()> {
        validate_name(&self.name)?;
        validate_transport(&self.transport)
    }

    pub fn same_server(&self, other: &Self) -> bool {
        match (&self.transport, &other.transport) {
            (McpTransport::Stdio { command: a, args: a_args, .. }, McpTransport::Stdio { command: b, args: b_args, .. }) => a == b && a_args == b_args,
            (McpTransport::Http { url: a, .. }, McpTransport::Http { url: b, .. }) => same_url(a, b),
            _ => false,
        }
    }
}

fn same_url(a: &str, b: &str) -> bool {
    match (url::Url::parse(a), url::Url::parse(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

pub fn validate_name(name: &str) -> Result<()> {
    let ok = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if ok { Ok(()) } else { fail(Errc::InvalidArgument, format!("`{name}` isn't a valid server name: use letters, digits, `-`, `_` or `.`")) }
}

pub fn parse_command(line: &str) -> Result<McpTransport> {
    let words = shlex::split(line).ok_or_else(|| invalid("the command line has an unclosed quote".into()))?;
    let mut words = words.into_iter().peekable();
    let mut env = BTreeMap::new();
    while let Some((name, value)) = words.peek().and_then(|word| env_assignment(word)) {
        env.insert(name.to_owned(), value.to_owned());
        words.next();
    }
    let command = words.next().ok_or_else(|| invalid(EMPTY.into()))?;
    Ok(McpTransport::Stdio { command, args: words.collect(), env })
}

fn env_assignment(word: &str) -> Option<(&str, &str)> {
    let (name, value) = word.split_once('=')?;
    let mut chars = name.chars();
    let first = chars.next()?;
    let valid = (first.is_ascii_alphabetic() || first == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    valid.then_some((name, value))
}

pub fn http(url: impl Into<String>, headers: impl IntoIterator<Item = (String, String)>) -> Result<McpTransport> {
    let transport = McpTransport::Http { url: url.into().trim().to_owned(), headers: headers.into_iter().collect() };
    validate_transport(&transport)?;
    Ok(transport)
}

fn validate_transport(transport: &McpTransport) -> Result<()> {
    let (url, headers) = match transport {
        McpTransport::Stdio { command, .. } if command.trim().is_empty() => return fail(Errc::InvalidArgument, EMPTY),
        McpTransport::Stdio { .. } => return Ok(()),
        McpTransport::Http { url, headers } => (url, headers),
    };
    let bad = |reason: &str| invalid(format!("`{url}` isn't a usable MCP url: {reason}"));
    let parsed = url::Url::parse(url).map_err(|e| bad(&e.to_string()))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(bad("the scheme must be http or https"));
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err(bad("there is no host"));
    }
    for (name, value) in headers {
        let header = http::HeaderName::from_bytes(name.as_bytes()).map_err(|_| bad_header(name))?;
        if RESERVED_HEADERS.contains(&header.as_str()) {
            return fail(Errc::InvalidArgument, format!("the `{name}` header is set by the MCP client and can't be overridden"));
        }
        http::HeaderValue::from_str(value).map_err(|_| bad_header(&format!("{name}: {value}")))?;
    }
    Ok(())
}

pub fn parse_header(line: &str) -> Result<(String, String)> {
    let (name, value) = line.split_once(':').ok_or_else(|| bad_header(line))?;
    let (name, value) = (name.trim(), value.trim());
    if http::HeaderName::from_bytes(name.as_bytes()).is_err() || http::HeaderValue::from_str(value).is_err() {
        return Err(bad_header(line));
    }
    Ok((name.to_owned(), value.to_owned()))
}

#[cfg(test)]
mod tests;
