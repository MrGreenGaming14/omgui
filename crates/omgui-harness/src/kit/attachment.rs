use std::io;
use tokio::io::{AsyncRead, AsyncReadExt};

#[cfg(feature = "claude")]
pub(crate) const SIGNATURE_BYTES: usize = 12;

#[cfg(feature = "claude")]
pub(crate) fn sniff_mime(header: &[u8]) -> Option<&'static str> {
    if header.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if header.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if header.starts_with(b"GIF87a") || header.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if header.starts_with(b"RIFF") && header.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else if header.starts_with(b"%PDF-") {
        Some("application/pdf")
    } else {
        None
    }
}

pub(crate) async fn read_bounded(
    reader: impl AsyncRead + Unpin,
    mut prefix: Vec<u8>,
    limit: usize,
) -> io::Result<Option<Vec<u8>>> {
    if prefix.len() > limit {
        return Ok(None);
    }
    let remaining = (limit - prefix.len()) as u64;
    reader.take(remaining.saturating_add(1)).read_to_end(&mut prefix).await?;
    Ok((prefix.len() <= limit).then_some(prefix))
}

#[cfg(any(feature = "omp", feature = "omp2"))]
pub(crate) async fn image_base64<'a>(
    attachment: &'a omgui_contracts_harness::Attachment,
    remaining: &mut usize,
) -> omgui_util_api::error::Result<Option<(&'a str, String)>> {
    use base64::Engine as _;
    use omgui_util_api::error::Errc;

    let Some(mime) = attachment.image_mime() else { return Ok(None) };
    let file = tokio::fs::File::open(&attachment.path).await?;
    let bytes = read_bounded(file, Vec::new(), *remaining).await?.ok_or_else(|| {
        omgui_util_api::error::err(Errc::InvalidArgument, format!("Image exceeds the {remaining} bytes available in this prompt’s local image budget"))
    })?;
    *remaining -= bytes.len();
    Ok(Some((mime, base64::engine::general_purpose::STANDARD.encode(bytes))))
}

#[cfg(test)]
#[path = "attachment_tests.rs"]
mod tests;
