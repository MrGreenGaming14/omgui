use super::*;

#[test]
fn random_hex_encodes_two_digits_per_byte() {
    assert!(random_hex(8).len() == 16 && random_hex(8) != random_hex(8));
}
