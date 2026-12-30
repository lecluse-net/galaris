use super::*;
#[test]
fn binary_offsets_count_input_bytes_and_preserve_every_byte() {
    let first = binary_page(b"\0\xffabc", "image/png", 0, 2);
    assert_eq!(first["content"], "AP8=");
    assert_eq!(first["next_offset"], 2);
    let second = binary_page(b"\0\xffabc", "image/png", 2, usize::MAX);
    assert_eq!(second["content"], "YWJj");
    assert!(second["next_offset"].is_null());
}
