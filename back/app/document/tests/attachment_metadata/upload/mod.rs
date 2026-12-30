use super::*;
use crate::core::storage::sealed_file;

#[test]
fn wide_rasters_still_require_valid_image_data() {
    let mut bytes = Vec::new();
    {
        let encoder = png::Encoder::new(&mut bytes, 16_001, 1);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&vec![42; 16_001]).unwrap();
    }
    assert!(validate_raster(sealed_file(&bytes).unwrap(), "image/png").is_ok());
    assert!(validate_raster(sealed_file(&bytes[..22]).unwrap(), "image/png").is_err());
}

#[tokio::test]
async fn tiff_requires_a_decodable_frame() {
    let mut image = b"II*\0\x08\0\0\0".to_vec();
    // One 8-bit grey pixel, in a single uncompressed strip following the IFD.
    let fields = [
        (256u16, 4u16, 1u32),
        (257, 4, 1),
        (258, 3, 8),
        (259, 3, 1),
        (262, 3, 1),
        (273, 4, 122),
        (277, 3, 1),
        (278, 4, 1),
        (279, 4, 1),
    ];
    image.extend((fields.len() as u16).to_le_bytes());
    for (tag, kind, value) in fields {
        image.extend(tag.to_le_bytes());
        image.extend(kind.to_le_bytes());
        image.extend(1u32.to_le_bytes());
        image.extend(value.to_le_bytes());
    }
    image.extend(0u32.to_le_bytes());
    image.push(42);
    assert!(validate_tiff(sealed_file(&image).unwrap()).await.is_ok());
    assert!(
        validate_tiff(sealed_file(&image[..10]).unwrap())
            .await
            .is_err()
    );
}
