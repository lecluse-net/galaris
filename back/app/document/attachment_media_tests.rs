use std::{env, fs, io::Cursor};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;

use super::*;

#[test]
fn attachment_raster_reads_png_structure_without_changing_original() {
    let mut original = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut original, 2, 1);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&[12, 72, 220, 100, 17, 61, 110, 255])
            .unwrap();
    }
    let mut source = Cursor::new(original.as_slice());
    assert_eq!(
        validate_raster(&mut source, "IMAGE/PNG; charset=binary").unwrap(),
        "image/png"
    );
    assert_eq!(source.position(), 0);
    assert!(matches!(
        validate_raster(&mut source, "image/jpeg"),
        Err(RasterError::MimeMismatch)
    ));
    let idat_body = original
        .windows(4)
        .position(|bytes| bytes == b"IDAT")
        .unwrap()
        + 4;
    original[idat_body] ^= 1;
    let mut corrupt = Cursor::new(original);
    assert!(matches!(
        validate_raster(&mut corrupt, "image/png"),
        Err(RasterError::Invalid)
    ));
}

#[derive(Deserialize)]
struct LegacyObservation {
    name: String,
    declared: String,
    bytes_b64: String,
    status: u16,
    media_type: Option<String>,
    error: Option<String>,
}

#[test]
#[ignore = "requires GALARIS_RASTER_HTTP_CORPUS with actual synthetic legacy HTTP responses"]
fn attachment_raster_matches_original_http() {
    let report = env::var_os("GALARIS_RASTER_HTTP_CORPUS").expect("legacy raster report path");
    let observations: Vec<LegacyObservation> =
        serde_json::from_slice(&fs::read(report).unwrap()).unwrap();
    assert!(observations.len() > 15);
    for case in observations {
        let mut input = Cursor::new(STANDARD.decode(&case.bytes_b64).unwrap());
        match validate_raster(&mut input, &case.declared) {
            Ok(media_type) => {
                assert_eq!(
                    (case.status, case.media_type.as_deref()),
                    (201, Some(media_type)),
                    "{}",
                    case.name
                );
                assert_eq!(input.position(), 0, "{}", case.name);
            }
            Err(error) => {
                assert!(
                    matches!(case.status, 422 | 500),
                    "{} unexpectedly refused with {error:?}",
                    case.name
                );
                if let Some(detail) = case.error {
                    assert_eq!(error.detail(), detail, "{}", case.name);
                }
            }
        }
    }
}
