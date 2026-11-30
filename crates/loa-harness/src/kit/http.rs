//! The link of [`super::engine::Wire::Http`]: requests `"VERB /path"` with a JSON body, events by server-sent events.

use loa_util::error::{Errc, Error, Result, fail};
use reqwest::{Client, Method, RequestBuilder, Response};
use serde_json::Value as Json;
use tokio::task::JoinHandle;

pub(super) struct Http {
    client: Client,
    base: String,
    /// Sent with every request: name and value.
    header: (&'static str, String),
    reader: JoinHandle<()>,
}

impl Http {
    /// Opens `GET events` at `base`; each event's data goes to `on_event`, then `on_end` runs when the stream ends.
    pub(super) async fn open(
        base: &str,
        header: (&'static str, String),
        events: &str,
        on_event: impl Fn(&str) + Send + 'static,
        on_end: impl FnOnce() + Send + 'static,
    ) -> Result<Self> {
        let (client, base) = (Client::new(), base.trim_end_matches('/').to_owned());
        let stream = send(client.get(format!("{base}{events}")).header(header.0, &header.1), &format!("GET {events}")).await?;
        let reader = tokio::spawn(async move {
            read(stream, on_event).await;
            on_end();
        });
        Ok(Self { client, base, header, reader })
    }

    /// Calls `method` (`"VERB /path"`); a `null` body sends none. The answer is `null` unless it is JSON.
    pub(super) async fn call(&self, method: &str, body: Json) -> Result<Json> {
        let invalid = |reason: String| Error::new(Errc::InvalidArgument, format!("`{method}`: {reason}"));
        let (verb, path) = method.split_once(' ').ok_or_else(|| invalid("not `VERB /path`".to_owned()))?;
        let verb = Method::from_bytes(verb.as_bytes()).map_err(|e| invalid(e.to_string()))?;
        let mut request = self.client.request(verb, format!("{}{path}", self.base)).header(self.header.0, &self.header.1);
        if !body.is_null() {
            request = request.json(&body);
        }
        let text = send(request, method).await?.text().await.map_err(|e| network(method, &e))?;
        Ok(serde_json::from_str(&text).unwrap_or(Json::Null))
    }

    pub(super) fn stop(&self) {
        self.reader.abort();
    }
}

impl Drop for Http {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

/// An error unless the server answers 2xx.
async fn send(request: RequestBuilder, what: &str) -> Result<Response> {
    let response = request.send().await.map_err(|e| network(what, &e))?;
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    fail(Errc::Protocol, format!("{what}: HTTP {status}: {}", response.text().await.unwrap_or_default()))
}

/// A refused or silent server is `Errc::Io`.
fn network(what: &str, error: &reqwest::Error) -> Error {
    let code = if error.is_connect() || error.is_timeout() { Errc::Io } else { Errc::Protocol };
    Error::new(code, format!("{what}: {error}"))
}

/// Reads the stream until it ends: `data:` lines of one event are joined with `\n`, a blank line ends it.
async fn read(mut events: Response, on_event: impl Fn(&str)) {
    let (mut buf, mut data) = (Vec::new(), None::<String>);
    loop {
        let chunk = match events.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break,
            Err(error) => return tracing::error!(%error, "the event stream failed"),
        };
        buf.extend_from_slice(&chunk);
        let mut start = 0;
        while let Some(end) = buf[start..].iter().position(|b| *b == b'\n') {
            let line = &buf[start..start + end];
            start += end + 1;
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.is_empty() {
                if let Some(data) = data.take() {
                    on_event(&data);
                }
            } else if let Some(value) = if line == b"data" { Some(&b""[..]) } else { line.strip_prefix(b"data:") } {
                let value = String::from_utf8_lossy(value.strip_prefix(b" ").unwrap_or(value));
                match &mut data {
                    Some(data) => {
                        data.push('\n');
                        data.push_str(&value);
                    }
                    None => data = Some(value.into_owned()),
                }
            }
        }
        buf.drain(..start);
    }
}
