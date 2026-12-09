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
    use omgui_contracts_harness::Attachment;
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
