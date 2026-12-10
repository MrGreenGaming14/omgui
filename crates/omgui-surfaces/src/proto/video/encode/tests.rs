use super::*;

#[test]
fn annex_b_parsing() {
    let au = [0, 0, 0, 1, 0x67, 0x42, 0, 0, 1, 0x68, 0xce, 0, 0, 0, 1, 0x65, 0x88, 0x84];
    assert_eq!(nal_types(Codec::H264, &au).collect::<Vec<_>>(), vec![7, 8, 5]);
    assert!(is_keyframe(Codec::H264, &au) && has_parameter_sets(Codec::H264, &au));
    let p_slice = [0, 0, 0, 1, 0x41, 0x9a, 0x02];
    assert!(!is_keyframe(Codec::H264, &p_slice) && has_picture(Codec::H264, &p_slice));
    assert!(is_keyframe(Codec::Hevc, &[0, 0, 0, 1, 0x40, 0x01, 0x0c, 0, 0, 0, 1, 0x26, 0x01, 0xaf]));
    assert!(!is_keyframe(Codec::Hevc, &[0, 0, 0, 1, 0x02, 0x01, 0xd0]));
    let aud_split = [0, 0, 0, 1, 9, 0xf0, 0, 0, 1, 0x65, 1, 0, 0, 0, 1, 9, 0xf0];
    assert_eq!(ffmpeg::next_access_unit(Codec::H264, &aud_split), Some(11));
}
