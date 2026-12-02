use base64::Engine as _;
use omgui_contracts::harness::Attachment;
use omgui_util::error::{Errc, Result, fail};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

const PDF_FILE_LIMIT: usize = 20_000_000;
pub(super) const PDF_SESSION_LIMIT: usize = 28_000_000;

fn attachment_type(header: &[u8]) -> Option<(&'static str, &'static str)> {
    let mime = if header.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if header.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if header.starts_with(b"GIF87a") || header.starts_with(b"GIF89a") {
        "image/gif"
    } else if header.starts_with(b"RIFF") && header.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else if header.starts_with(b"%PDF-") {
        return Some(("document", "application/pdf"));
    } else {
        return None;
    };
    Some(("image", mime))
}

pub(super) async fn block(attachment: &Attachment, pdf_bytes: &mut usize) -> Result<Value> {
    let mut file = tokio::fs::File::open(&attachment.path).await?;
    let mut bytes = Vec::with_capacity(12);
    (&mut file).take(12).read_to_end(&mut bytes).await?;
    let Some((kind, mime)) = attachment_type(&bytes) else {
        return Ok(json!({"type": "text", "text": format!("Attached file: {}", attachment.path.display())}));
    };
    if kind == "document" {
        // Bound the bytes read and encoded locally. The provider validates its PDF page limits.
        let remaining = PDF_SESSION_LIMIT.saturating_sub(*pdf_bytes);
        let limit = remaining.min(PDF_FILE_LIMIT);
        if bytes.len() <= limit {
            file.take((limit + 1 - bytes.len()) as u64).read_to_end(&mut bytes).await?;
        }
        if bytes.len() > limit {
            return fail(Errc::Parse, if remaining < PDF_FILE_LIMIT {
                "Claude PDF attachments are limited to 28 MB per session"
            } else {
                "Claude PDF attachments are limited to 20 MB per file"
            });
        }
        *pdf_bytes += bytes.len();
    } else {
        file.read_to_end(&mut bytes).await?;
    }
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    Ok(json!({"type": kind, "source": {"type": "base64", "media_type": mime, "data": data}}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn claude_attachments_sniff_atomically_and_leave_pdf_validation_to_the_provider() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("picture.jpg");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\nimage").unwrap();
        let mut total = 0;
        let image = block(&Attachment { path: png, mime: Some("image/jpeg".into()) }, &mut total).await.unwrap();
        assert_eq!(image["source"]["media_type"], "image/png");
        assert_eq!(total, 0);

        let path = dir.path().join("document.bin");
        let attachment = Attachment { path: path.clone(), mime: None };
        let mut data = b"%PDF-1.7\n".to_vec();
        data.extend_from_slice("<</Type /Page>>".repeat(101).as_bytes());
        std::fs::write(&path, &data).unwrap();
        let document = block(&attachment, &mut total).await.unwrap();
        assert_eq!(document["type"], "document");
        assert_eq!(total, data.len());

        total = PDF_SESSION_LIMIT - 10;
        assert!(block(&attachment, &mut total).await.unwrap_err().msg.contains("28 MB"));
        assert_eq!(total, PDF_SESSION_LIMIT - 10);

        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len((PDF_FILE_LIMIT + 1) as u64).unwrap();
        assert!(block(&attachment, &mut 0).await.unwrap_err().msg.contains("20 MB"));
    }
}
