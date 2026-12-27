//! PNG comparison in source pixels. Coordinates are clipped to the larger
//! canvas. Invisible RGB values under fully transparent pixels do not differ.
use super::{INVALID, InferenceError, Value, json};
use image::{DynamicImage, GenericImageView, ImageFormat, ImageReader, Limits};
use std::io::Cursor;

fn decode(bytes: Vec<u8>, capacity: usize) -> Option<DynamicImage> {
    let mut decoder = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
    let mut limits = Limits::no_limits();
    limits.max_alloc = Some(capacity as u64);
    decoder.limits(limits);
    decoder.decode().ok()
}

fn visible(image: &DynamicImage, x: u32, y: u32) -> [u8; 4] {
    if !image.in_bounds(x, y) {
        return [0; 4];
    }
    let [red, green, blue, alpha] = image.get_pixel(x, y).0;
    let scale = |v| ((u16::from(v) * u16::from(alpha) + 127) / 255) as u8;
    [scale(red), scale(green), scale(blue), alpha]
}

pub(super) fn compare(
    a: Vec<u8>,
    b: Vec<u8>,
    region: Value,
) -> Result<Option<Value>, InferenceError> {
    let capacity = crate::core::allocation_capacity();
    // The verified hashes remain useful even if the decoder cannot allocate
    // both pixel buffers. Never report a pixel comparison in that case.
    let Some(left) = decode(a, capacity) else {
        return Ok(None);
    };
    let Some(right) = decode(b, capacity.saturating_sub(left.as_bytes().len())) else {
        return Ok(None);
    };
    let width = left.width().max(right.width());
    let height = left.height().max(right.height());
    let field = |key: &str, default| -> Result<u32, InferenceError> {
        if region.is_null() {
            return Ok(default);
        }
        let value = region[key].as_u64().ok_or(INVALID)?;
        Ok(u32::try_from(value).unwrap_or(u32::MAX))
    };
    let (x, y) = (field("x", 0)?, field("y", 0)?);
    let end_x = width.min(x.saturating_add(field("width", width)?));
    let end_y = height.min(y.saturating_add(field("height", height)?));
    if x >= end_x || y >= end_y {
        return Err(INVALID);
    }
    let (mut x0, mut y0, mut x1, mut y1) = (width, height, 0, 0);
    let mut changed = 0u64;
    for row in y..end_y {
        let span = |image: &DynamicImage| {
            if row < image.height() {
                image.width()
            } else {
                0
            }
        };
        for col in x..end_x.min(span(&left).max(span(&right))) {
            if visible(&left, col, row) != visible(&right, col, row) {
                changed += 1;
                x0 = x0.min(col);
                x1 = x1.max(col);
                y0 = y0.min(row);
                y1 = y1.max(row);
            }
        }
    }
    let bounds = (changed != 0).then(|| json!({"x":x0, "y":y0, "width":x1-x0+1, "height":y1-y0+1}));
    Ok(Some(
        json!({"unit":"pixel","before_size":left.dimensions(),"after_size":right.dimensions(),
        "compared_region":{"x":x,"y":y,"width":end_x-x,"height":end_y-y},
        "changed_pixels":changed,"changed_bounds":bounds}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compares_clipped_regions_and_ignores_hidden_colours() {
        let image = |pixels: &[u8]| {
            let mut out = Vec::new();
            {
                let mut encoder = png::Encoder::new(&mut out, 3, 1);
                encoder.set_color(png::ColorType::Rgba);
                encoder
                    .write_header()
                    .unwrap()
                    .write_image_data(pixels)
                    .unwrap();
            }
            out
        };
        let before = image(&[0; 12]);
        let after = image(&[255, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 255]);
        let full = compare(before.clone(), after.clone(), Value::Null)
            .unwrap()
            .unwrap();
        assert_eq!(full["changed_pixels"], 2);
        let region = json!({"x":1,"y":0,"width":10,"height":1});
        let cropped = compare(before, after, region).unwrap().unwrap();
        assert_eq!(cropped["changed_pixels"], 1);
        assert_eq!(
            cropped["changed_bounds"],
            json!({"x":2,"y":0,"width":1,"height":1})
        );
    }
}
