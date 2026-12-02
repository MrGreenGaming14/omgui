use crate::kit::attachment::{SIGNATURE_BYTES, read_bounded, sniff_mime};
use base64::Engine as _;
use omgui_contracts::harness::Attachment;
use omgui_util::error::{Errc, Result, fail};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

const PDF_FILE_LIMIT: usize = 20_000_000;
pub(super) const PDF_SESSION_LIMIT: usize = 28_000_000;

// Local memory limits for inline image encoding. Claude can enforce stricter limits.
const IMAGE_FILE_LIMIT: usize = 5_000_000;
const IMAGE_PROMPT_LIMIT: usize = 20_000_000;

pub(super) async fn blocks(attachments: &[Attachment], pdf_bytes: &mut usize) -> Result<Vec<Value>> {
    let mut image_bytes = IMAGE_PROMPT_LIMIT;
    let mut blocks = Vec::with_capacity(attachments.len());
    for attachment in attachments {
        blocks.push(block(attachment, pdf_bytes, &mut image_bytes).await?);
    }
    Ok(blocks)
}

async fn block(attachment: &Attachment, pdf_bytes: &mut usize, image_bytes: &mut usize) -> Result<Value> {
    let mut file = tokio::fs::File::open(&attachment.path).await?;
    let mut prefix = Vec::with_capacity(SIGNATURE_BYTES);
    (&mut file).take(SIGNATURE_BYTES as u64).read_to_end(&mut prefix).await?;
    let Some(mime) = sniff_mime(&prefix) else {
        return Ok(json!({"type": "text", "text": format!("Attached file: {}", attachment.path.display())}));
    };

    // Claude validates PDF page limits. The app limits the bytes read and encoded locally.
    let pdf = mime == "application/pdf";
    let (kind, file_limit, remaining, file_error, budget_error) = if pdf {
        ("document", PDF_FILE_LIMIT, PDF_SESSION_LIMIT.saturating_sub(*pdf_bytes),
            "Claude PDF attachments are limited to 20 MB per file",
            "Claude PDF attachments are limited to 28 MB per session")
    } else {
        ("image", IMAGE_FILE_LIMIT, *image_bytes,
            "Inline Claude images are limited locally to 5 MB per file",
            "Inline Claude images are limited locally to 20 MB per prompt")
    };
    let Some(bytes) = read_bounded(file, prefix, file_limit.min(remaining)).await? else {
        let code = if pdf { Errc::Parse } else { Errc::InvalidArgument };
        return fail(code, if remaining < file_limit { budget_error } else { file_error });
    };
    if pdf {
        *pdf_bytes += bytes.len();
    } else {
        *image_bytes -= bytes.len();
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
        let mut image_bytes = IMAGE_PROMPT_LIMIT;
        let image = block(&Attachment { path: png, mime: Some("image/jpeg".into()) }, &mut total, &mut image_bytes).await.unwrap();
        assert_eq!(image["source"]["media_type"], "image/png");
        assert_eq!(total, 0);

        let path = dir.path().join("document.bin");
        let attachment = Attachment { path: path.clone(), mime: None };
        let mut data = b"%PDF-1.7\n".to_vec();
        data.extend_from_slice("<</Type /Page>>".repeat(101).as_bytes());
        std::fs::write(&path, &data).unwrap();
        let document = block(&attachment, &mut total, &mut image_bytes).await.unwrap();
        assert_eq!(document["type"], "document");
        assert_eq!(total, data.len());

        total = PDF_SESSION_LIMIT - 10;
        assert!(block(&attachment, &mut total, &mut image_bytes).await.unwrap_err().msg.contains("28 MB"));
        assert_eq!(total, PDF_SESSION_LIMIT - 10);

        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len((PDF_FILE_LIMIT + 1) as u64).unwrap();
        assert!(block(&attachment, &mut 0, &mut image_bytes).await.unwrap_err().msg.contains("20 MB"));
    }

    #[tokio::test]
    async fn claude_attachments_reject_over_budget_images_without_charging_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("picture.png");
        std::fs::write(&path, b"\x89PNG\r\n\x1a\nimage").unwrap();
        let attachment = Attachment { path: path.clone(), mime: None };
        let mut total = 0;
        let mut image_bytes = 12;
        let error = block(&attachment, &mut total, &mut image_bytes).await.unwrap_err();
        assert!(error.msg.contains("20 MB per prompt"));
        assert_eq!(image_bytes, 12);

        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_len((IMAGE_FILE_LIMIT + 1) as u64).unwrap();
        assert!(blocks(&[attachment], &mut total).await.unwrap_err().msg.contains("5 MB per file"));
        assert_eq!(total, 0);
    }
}
