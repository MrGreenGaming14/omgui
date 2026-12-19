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
    assert!(block(&attachment, &mut total, &mut image_bytes).await.unwrap_err().message.contains("28 MB"));
    assert_eq!(total, PDF_SESSION_LIMIT - 10);

    let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len((PDF_FILE_LIMIT + 1) as u64).unwrap();
    assert!(block(&attachment, &mut 0, &mut image_bytes).await.unwrap_err().message.contains("20 MB"));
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
    assert!(error.message.contains("20 MB per prompt"));
    assert_eq!(image_bytes, 12);

    let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_len((IMAGE_FILE_LIMIT + 1) as u64).unwrap();
    assert!(blocks(&[attachment], &mut total).await.unwrap_err().message.contains("5 MB per file"));
    assert_eq!(total, 0);
}
