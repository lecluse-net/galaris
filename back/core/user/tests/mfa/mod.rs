use super::*;

#[test]
fn rfc_vector_and_replay_window() {
    let secret = BASE32_NOPAD.encode(b"12345678901234567890");
    assert_eq!(verify_totp(&secret, "287082", None, 59).unwrap(), Some(1));
    assert_eq!(verify_totp(&secret, "287082", Some(1), 59).unwrap(), None);
    assert_eq!(verify_totp(&secret, "287 082", None, 61).unwrap(), Some(1));
    assert_eq!(verify_totp(&secret, "287082", None, 90).unwrap(), None);
}
