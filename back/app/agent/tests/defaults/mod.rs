use super::bundled_avatar;

#[test]
fn bundled_assistant_portrait_is_normalized_to_a_bounded_jpeg() {
    let bytes = bundled_avatar().unwrap();
    assert!(bytes.starts_with(b"\xff\xd8\xff"));
    let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg).unwrap();
    assert_eq!((image.width(), image.height()), (500, 500));
}
