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

/// Read a payload from the same stream used to obtain its prefix. Read one extra byte to
/// distinguish a file of exactly `limit` bytes from a larger file without relying on metadata.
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
    attachment: &'a omgui_contracts::harness::Attachment,
    remaining: &mut usize,
) -> omgui_util::error::Result<Option<(&'a str, String)>> {
    use base64::Engine as _;
    use omgui_util::error::{Errc, Error};

    // OMP and OMP2 accept the MIME types declared by the composer, including formats outside
    // the signature set used by Claude.
    let Some(mime) = attachment.image_mime() else { return Ok(None) };
    let file = tokio::fs::File::open(&attachment.path).await?;
    let bytes = read_bounded(file, Vec::new(), *remaining).await?.ok_or_else(|| {
        Error::new(Errc::InvalidArgument, format!("Image exceeds the {remaining} bytes available in this prompt’s local image budget"))
    })?;
    *remaining -= bytes.len();
    Ok(Some((mime, base64::engine::general_purpose::STANDARD.encode(bytes))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bounded_attachment_read_includes_the_prefix_and_stops_at_one_extra_byte() {
        let mut exact = &b"tail"[..];
        assert_eq!(read_bounded(&mut exact, b"head".to_vec(), 8).await.unwrap().unwrap().as_slice(), b"headtail");

        let mut too_long = &b"tail remaining"[..];
        assert!(read_bounded(&mut too_long, b"head".to_vec(), 7).await.unwrap().is_none());
        assert_eq!(too_long, b" remaining");

        let mut oversized_prefix = &b"tail"[..];
        assert!(read_bounded(&mut oversized_prefix, b"head".to_vec(), 3).await.unwrap().is_none());
        assert_eq!(oversized_prefix, b"tail");
    }

    #[cfg(feature = "claude")]
    #[test]
    fn signatures_distinguish_webp_from_other_riff_files() {
        assert_eq!(sniff_mime(b"RIFF\0\0\0\0WEBP"), Some("image/webp"));
        assert_eq!(sniff_mime(b"RIFF\0\0\0\0WAVE"), None);
        assert_eq!(sniff_mime(b"%PDF-1.7"), Some("application/pdf"));
        assert_eq!(sniff_mime(b"\x89PNG"), None);
    }

    #[cfg(any(feature = "omp", feature = "omp2"))]
    #[tokio::test]
    async fn inline_images_charge_one_prompt_budget_and_keep_declared_types() {
        use omgui_contracts::harness::Attachment;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("picture.bmp");
        std::fs::write(&path, b"BMdata").unwrap();
        let attachment = Attachment { path, mime: Some("image/bmp".into()) };
        let mut remaining = 10;
        let (mime, encoded) = image_base64(&attachment, &mut remaining).await.unwrap().unwrap();
        assert_eq!(mime, "image/bmp");
        assert_eq!(encoded, "Qk1kYXRh");
        assert_eq!(remaining, 4);
        assert!(image_base64(&attachment, &mut remaining).await.is_err());
        assert_eq!(remaining, 4);
    }
}
