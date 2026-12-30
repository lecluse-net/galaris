use super::*;
#[test]
fn derivative_must_be_a_bounded_webp() {
    for width in [320, 321] {
        let mut data = Cursor::new(Vec::new());
        DynamicImage::new_rgba8(width, 20)
            .write_to(&mut data, ImageFormat::Png)
            .unwrap();
        let output = webp(data.into_inner());
        if width == 320 {
            let image =
                image::load_from_memory_with_format(&output.unwrap(), ImageFormat::WebP)
                    .unwrap();
            assert_eq!((image.width(), image.height()), (320, 20));
        } else {
            assert!(output.is_none())
        }
    }
    assert!(webp(b"not an image".to_vec()).is_none());
}
