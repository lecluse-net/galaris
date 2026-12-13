//! Minimal single-page PDF with one lossless RGB image at 144 dpi.
//! All object dictionaries are fixed except for numeric dimensions and offsets.
use super::{INVALID, InferenceError};
use flate2::{Compression, write::ZlibEncoder};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use std::io::{Cursor, Write};
const PIXELS: u64 = 16_000_000;

pub(super) fn encode(bytes: Vec<u8>) -> Result<Vec<u8>, InferenceError> {
    let reader = ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .map_err(|_| INVALID)?;
    match reader.format() {
        Some(ImageFormat::Png) => {
            let png =
                image::codecs::png::PngDecoder::new(Cursor::new(&bytes)).map_err(|_| INVALID)?;
            if png.is_apng().map_err(|_| INVALID)? {
                return Err(INVALID);
            }
        }
        Some(ImageFormat::Jpeg) => {}
        Some(ImageFormat::WebP) => {
            let webp =
                image::codecs::webp::WebPDecoder::new(Cursor::new(&bytes)).map_err(|_| INVALID)?;
            if webp.has_animation() {
                return Err(INVALID);
            }
        }
        _ => return Err(INVALID),
    }
    let mut decoder = reader.into_decoder().map_err(|_| INVALID)?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > PIXELS || w.max(h) > 28000 {
        return Err(INVALID);
    }
    let orientation = decoder.orientation().map_err(|_| INVALID)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(|_| INVALID)?;
    image.apply_orientation(orientation);
    let image = image.into_rgba8();
    let (w, h) = image.dimensions();
    let mut stream = ZlibEncoder::new(Vec::new(), Compression::fast());
    let mut row = Vec::with_capacity(w as usize * 3);
    for line in image.rows() {
        row.clear();
        for pixel in line {
            let alpha = u32::from(pixel[3]);
            for &channel in &pixel.0[..3] {
                row.push(((u32::from(channel) * alpha + 255 * (255 - alpha) + 127) / 255) as u8);
            }
        }
        stream.write_all(&row).map_err(|_| INVALID)?;
    }
    let stream = stream.finish().map_err(|_| INVALID)?;
    let (width, height) = (w as f64 / 2., h as f64 / 2.);
    let commands = format!("q\n{width} 0 0 {height} 0 0 cm\n/Frame Do\nQ\n");
    let mut out = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::new();
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_owned(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] /Resources << /XObject << /Frame 4 0 R >> >> /Contents 5 0 R >>"
        ),
        format!(
            "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /Length {} >>",
            stream.len()
        ),
        format!("<< /Length {} >>", commands.len()),
    ];
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        writeln!(out, "{} 0 obj\n{object}", i + 1).map_err(|_| INVALID)?;
        if i >= 3 {
            out.extend_from_slice(b"stream\n");
            out.extend_from_slice(if i == 3 { &stream } else { commands.as_bytes() });
            out.extend_from_slice(b"\nendstream\n");
        }
        out.extend_from_slice(b"endobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
    for offset in offsets {
        writeln!(out, "{offset:010} 00000 n ").map_err(|_| INVALID)?;
    }
    writeln!(
        out,
        "trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF"
    )
    .map_err(|_| INVALID)?;
    Ok(out)
}
