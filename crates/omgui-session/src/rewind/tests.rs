use super::*;

#[test]
fn rewind_operation_roundtrips_numbered_image_paths() {
    let operation = Operation {
        id: NodeId(12),
        binding: RewindBinding { session_id: "s".into(), operation_id: "12".into(), target: NodeId(4) },
        checkpoint: 3, source_revision: 11, phase: Phase::Pending,
        draft: RewindDraft {
            text: "describe [Image #3]".into(),
            attachments: DraftAttachments { images: [(3, "image.png".into())].into(), ..Default::default() },
        },
    };
    let expected = operation.draft.clone();
    let encoded = serde_json::to_string(&Record::Rewind(operation)).unwrap();
    let Record::Rewind(decoded) = serde_json::from_str(&encoded).unwrap() else { panic!("expected the pending rewind") };
    assert_eq!(decoded.draft, expected);
}
