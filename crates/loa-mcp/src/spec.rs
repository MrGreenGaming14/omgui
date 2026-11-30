use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use loa_util::error::{Errc, Error, Result, fail};

const EMPTY: &str = "the command line is empty";

fn invalid(msg: String) -> Error {
    Error::new(Errc::InvalidArgument, msg)
}

fn bad_header(header: &str) -> Error {
    invalid(format!("`{header}` isn't a valid HTTP header"))
}

/// Headers the streamable HTTP client sets itself.
const RESERVED_HEADERS: &[&str] = &["accept", "mcp-session-id", "last-event-id", "mcp-protocol-version"];

/// One registered server, as the central config stores it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerSpec {
    pub name: String,
    /// A disabled server is kept in the config but never started.
    #[serde(default = "enabled_default")]
    pub enabled: bool,
    #[serde(flatten)]
    pub transport: Transport,
}

fn enabled_default() -> bool {
    true
}

/// How the client reaches the server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Transport {
    Stdio(StdioSpec),
    Http(HttpSpec),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StdioSpec {
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Added to the app's own environment.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Working directory; the app's own when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpSpec {
    pub url: String,
    /// Sent with every request, e.g. `Authorization`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
}

impl ServerSpec {
    pub fn new(name: impl Into<String>, transport: Transport) -> Result<Self> {
        let spec = Self { name: name.into(), enabled: true, transport };
        spec.validate()?;
        Ok(spec)
    }

    /// Checks the name, and the url and headers of an HTTP server.
    pub fn validate(&self) -> Result<()> {
        validate_name(&self.name)?;
        match &self.transport {
            Transport::Stdio(stdio) if stdio.command.trim().is_empty() => fail(Errc::InvalidArgument, EMPTY),
            Transport::Stdio(_) => Ok(()),
            Transport::Http(http) => http.validate(),
        }
    }

    /// Whether both specs reach the same server, whatever their names.
    pub fn same_server(&self, other: &Self) -> bool {
        match (&self.transport, &other.transport) {
            (Transport::Stdio(a), Transport::Stdio(b)) => a.command == b.command && a.args == b.args && a.cwd == b.cwd,
            (Transport::Http(a), Transport::Http(b)) => same_url(&a.url, &b.url),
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

/// Server names key the config and prefix tool names in harnesses: letters, digits, `-`, `_` and `.` only.
pub fn validate_name(name: &str) -> Result<()> {
    let ok = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if ok { Ok(()) } else { fail(Errc::InvalidArgument, format!("`{name}` isn't a valid server name: use letters, digits, `-`, `_` or `.`")) }
}

impl StdioSpec {
    /// Parses a shell style command line; leading `NAME=value` words become environment variables.
    pub fn parse(line: &str) -> Result<Self> {
        let words = shlex::split(line).ok_or_else(|| invalid("the command line has an unclosed quote".into()))?;
        let mut words = words.into_iter().peekable();
        let mut env = BTreeMap::new();
        while let Some((name, value)) = words.peek().and_then(|word| env_assignment(word)) {
            env.insert(name.to_owned(), value.to_owned());
            words.next();
        }
        let command = words.next().ok_or_else(|| invalid(EMPTY.into()))?;
        Ok(Self { command, args: words.collect(), env, cwd: None })
    }

    /// The command line [`StdioSpec::parse`] reads back into this spec; `None` when a word holds a NUL byte.
    pub fn command_line(&self) -> Option<String> {
        let mut line = String::new();
        for (name, value) in &self.env {
            line.push_str(name);
            line.push('=');
            line.push_str(&shlex::try_quote(value).ok()?);
            line.push(' ');
        }
        let words = std::iter::once(self.command.as_str()).chain(self.args.iter().map(String::as_str));
        line.push_str(&shlex::try_join(words).ok()?);
        Some(line)
    }
}

/// `NAME=value` with a shell variable name.
fn env_assignment(word: &str) -> Option<(&str, &str)> {
    let (name, value) = word.split_once('=')?;
    let mut chars = name.chars();
    let first = chars.next()?;
    let valid = (first.is_ascii_alphabetic() || first == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    valid.then_some((name, value))
}

impl HttpSpec {
    /// An HTTP server at `url` with extra request headers.
    pub fn new(url: impl Into<String>, headers: impl IntoIterator<Item = (String, String)>) -> Result<Self> {
        let spec = Self { url: url.into().trim().to_owned(), headers: headers.into_iter().collect() };
        spec.validate()?;
        Ok(spec)
    }

    pub fn validate(&self) -> Result<()> {
        let bad = |reason: &str| invalid(format!("`{}` isn't a usable MCP url: {reason}", self.url));
        let url = url::Url::parse(&self.url).map_err(|e| bad(&e.to_string()))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(bad("the scheme must be http or https"));
        }
        if url.host_str().is_none_or(str::is_empty) {
            return Err(bad("there is no host"));
        }
        for (name, value) in &self.headers {
            let header = http::HeaderName::from_bytes(name.as_bytes()).map_err(|_| bad_header(name))?;
            if RESERVED_HEADERS.contains(&header.as_str()) {
                return fail(Errc::InvalidArgument, format!("the `{name}` header is set by the MCP client and can't be overridden"));
            }
            http::HeaderValue::from_str(value).map_err(|_| bad_header(&format!("{name}: {value}")))?;
        }
        Ok(())
    }
}

/// Parses one `Name: value` header line from the add server form.
pub fn parse_header(line: &str) -> Result<(String, String)> {
    let (name, value) = line.split_once(':').ok_or_else(|| bad_header(line))?;
    let (name, value) = (name.trim(), value.trim());
    if http::HeaderName::from_bytes(name.as_bytes()).is_err() || http::HeaderValue::from_str(value).is_err() {
        return Err(bad_header(line));
    }
    Ok((name.to_owned(), value.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines_parse_and_round_trip() {
        let env = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect::<BTreeMap<_, _>>();
        for (line, command, args, vars) in [
            (r#"TOKEN=a\ b DEBUG=1 npx -y "@scope/server name" --dir='/tmp/x y'"#, "npx", &["-y", "@scope/server name", "--dir=/tmp/x y"][..], env(&[("TOKEN", "a b"), ("DEBUG", "1")])),
            ("server KEY=value", "server", &["KEY=value"][..], env(&[])),
        ] {
            let spec = StdioSpec::parse(line).unwrap();
            assert_eq!((spec.command.as_str(), spec.args.clone(), spec.env.clone()), (command, args.iter().map(|a| (*a).to_owned()).collect(), vars));
            assert_eq!(StdioSpec::parse(&spec.command_line().unwrap()).unwrap(), spec);
        }
        for (line, want) in [("  ", "empty"), ("A=1", "empty"), ("npx 'open", "unclosed")] {
            assert!(StdioSpec::parse(line).unwrap_err().to_string().contains(want), "{line}");
        }
    }

    #[test]
    fn urls_headers_and_names_are_checked() {
        assert!(HttpSpec::new("https://mcp.example.com/mcp", []).is_ok());
        for (url, header, want) in [("ftp://example.com", "X", "scheme"), ("not a url", "X", "usable"), ("http://h/mcp", "Mcp-Session-Id", "can't be overridden"), ("http://h/mcp", "Bad Header", "valid HTTP header")] {
            let e = HttpSpec::new(url, [(header.to_owned(), "x".to_owned())]).unwrap_err();
            assert!(e.code == Errc::InvalidArgument && e.msg.contains(want), "{e}");
        }
        assert_eq!(parse_header("Authorization:  Bearer abc ").unwrap(), ("Authorization".to_owned(), "Bearer abc".to_owned()));
        assert!(parse_header("no colon").is_err());
        for (name, ok) in [("hub-mcp_2.0", true), ("", false), ("has space", false), ("a/b", false)] {
            assert_eq!(validate_name(name).is_ok(), ok, "{name}");
        }
        let spec = ServerSpec::new("fs", Transport::Stdio(StdioSpec::parse("mcp-fs /tmp").unwrap())).unwrap();
        let json = serde_json::to_value(&spec).unwrap();
        assert_eq!(json, serde_json::json!({"name": "fs", "enabled": true, "type": "stdio", "command": "mcp-fs", "args": ["/tmp"]}));
        assert_eq!(serde_json::from_value::<ServerSpec>(json).unwrap(), spec);
    }
}
