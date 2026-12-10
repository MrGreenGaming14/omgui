use super::*;

#[test]
fn version_banners_and_vnc_responses() {
    let banners = [b"RFB 003.008\n", b"RFB 003.889\n", b"RFB 003.007\n", b"RFB 003.005\n", b"RFB 004.000\n", b"HTTP/1.1 200"];
    assert_eq!(banners.map(|b| parse_version(b).ok()), [Some(8), Some(8), Some(7), Some(3), None, None]);
    let zero = 0x8CA6_4DE9_C1B1_23A7u64.to_be_bytes();
    assert_eq!(vnc_response(b"\x80", &[0; 16]), [zero, zero].concat()[..]);
    let key: Vec<u8> = 0x0123_4567_89AB_CDEFu64.to_be_bytes().iter().map(|b| b.reverse_bits()).collect();
    let mut challenge = [0; 16];
    challenge[..8].copy_from_slice(b"Now is t");
    assert_eq!(vnc_response(&key, &challenge)[..8], 0x3FA4_0E8A_984D_4815u64.to_be_bytes());
}
