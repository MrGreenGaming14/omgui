use omgui_util_api::error::{Errc, Error, Result};
use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const MAX_HEADER: u64 = 4096;
const MAX_MESSAGE: usize = 8 * 1024 * 1024;

fn protocol(message: &str) -> Error { omgui_util_api::error::err(Errc::Protocol, format!("LSP: {message}")) }

pub async fn write_frame(writer: &mut (impl AsyncWrite + Unpin), message: &Value) -> Result<()> {
    let bytes = serde_json::to_vec(message)?;
    if bytes.len() > MAX_MESSAGE { return Err(protocol("outgoing message too large")); }
    writer.write_all(format!("Content-Length: {}\r\n\r\n", bytes.len()).as_bytes()).await?;
    writer.write_all(&bytes).await?;
    writer.flush().await?;
    Ok(())
}

pub async fn read_frame(reader: &mut (impl AsyncBufRead + Unpin)) -> Result<Value> {
    let mut header = reader.take(MAX_HEADER);
    let mut length = None;
    let mut line = String::new();
    loop {
        line.clear();
        header.read_line(&mut line).await?;
        let Some(line) = line.strip_suffix("\r\n") else { return Err(protocol("truncated or oversized header")) };
        if line.is_empty() { break; }
        let (name, value) = line.split_once(':').ok_or_else(|| protocol("invalid header"))?;
        if name.eq_ignore_ascii_case("Content-Length") {
            if length.is_some() { return Err(protocol("duplicate Content-Length")); }
            length = Some(value.trim().parse::<usize>().map_err(|_| protocol("invalid Content-Length"))?);
        }
    }
    let length = length.filter(|n| (1..=MAX_MESSAGE).contains(n)).ok_or_else(|| protocol("missing or out-of-bounds Content-Length"))?;
    let mut bytes = vec![0; length];
    header.into_inner().read_exact(&mut bytes).await?;
    serde_json::from_slice(&bytes).map_err(|_| protocol("invalid JSON"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rejects_ambiguous_or_truncated_frames() {
        for frame in [
            "Content-Length: 2\r\nContent-Length: 2\r\n\r\n{}",
            "Content-Length: 2\r\n\r\n{",
            "Content-Length: 2\r\n\r\n}{",
        ] {
            assert!(read_frame(&mut frame.as_bytes()).await.is_err());
        }
        let huge = format!("Content-Length: {}\r\n\r\n", MAX_MESSAGE + 1);
        assert_eq!(read_frame(&mut huge.as_bytes()).await.unwrap_err().code, Errc::Protocol);
    }
}
