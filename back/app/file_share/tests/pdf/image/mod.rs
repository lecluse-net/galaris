use super::*;
use crate::app::file_share::pdf_reader::{self, page_count};

#[tokio::test]
async fn export_preserves_every_frame_and_long_image_dimensions() {
    let mut gif = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff".to_vec();
    for code in [0x44, 0x4c] {
        gif.extend_from_slice(b",\0\0\0\0\x01\0\x01\0\0\x02\x02");
        gif.extend_from_slice(&[code, 1, 0]);
    }
    gif.push(b';');
    let (pdf, count) = encode(gif).await.unwrap();
    assert_eq!(count, 2);
    assert_eq!(page_count(&pdf).await.unwrap(), 2);
    let cancel = tokio_util::sync::CancellationToken::new();
    let pages = pdf_reader::extract_text(pdf, &cancel).await.unwrap();
    assert_eq!(pages, ["", ""]);
    assert!(matches!(
        pdf_reader::extract_text(b"invalid".to_vec(), &cancel).await,
        Err(pdf_reader::Error::InvalidPdf)
    ));

    let mut png = Cursor::new(Vec::new());
    DynamicImage::new_rgb8(28_001, 1)
        .write_to(&mut png, ImageFormat::Png)
        .unwrap();
    let (pdf, count) = encode(png.into_inner()).await.unwrap();
    assert_eq!(count, 1);
    assert_eq!(page_count(&pdf).await.unwrap(), 1);
}
