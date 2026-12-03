//! Bounded PNG validation and pixel comparison for editable drawings.

use std::io::{BufRead, Cursor, Read, Write};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use galaris_runtime_protocol::{receive, send};
use png::{BitDepth, ColorType, DecodeOptions, Decoder, Encoder, Limits, Transformations};
use serde::{Deserialize, Serialize};
use serde_json::json;

const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_SIDE: u32 = 2048;
const MAX_DECODER_BYTES: usize = 32 * 1024 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Codec {
    Png,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    codec: Codec,
}

pub(crate) fn validate_declarative_png(source: &[u8]) -> Result<(), &'static str> {
    let Definition { codec: Codec::Png } = serde_json::from_slice(source)
        .map_err(|_| "Unavailable declarative Document codec")?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Request {
    Describe {
        definition: String,
    },
    Initial,
    Validate {
        size: usize,
    },
    Compare {
        before_size: usize,
        after_size: usize,
        region: Option<Region>,
    },
}

#[derive(Clone, Copy, Deserialize, Serialize)]
struct Region {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

struct Image {
    width: u32,
    height: u32,
    color: ColorType,
    depth: BitDepth,
    bytes: Vec<u8>,
}

fn png(content: &[u8]) -> Result<Image, &'static str> {
    if content.len() > MAX_BYTES {
        return Err("PNG exceeds the drawing size limit");
    }
    // Metadata does not take part in drawing validation or comparison.
    let mut options = DecodeOptions::default();
    options.set_ignore_text_chunk(true);
    options.set_ignore_iccp_chunk(true);
    options.set_ignore_checksums(false);
    options.set_skip_ancillary_crc_failures(false);
    let mut decoder = Decoder::new_with_options(Cursor::new(content), options);
    decoder.set_limits(Limits {
        bytes: MAX_DECODER_BYTES,
    });
    decoder.set_transformations(Transformations::EXPAND);
    let header = decoder
        .read_header_info()
        .map_err(|_| "invalid PNG drawing header")?;
    if header.width > MAX_SIDE || header.height > MAX_SIDE {
        return Err("drawing exceeds the PNG dimension limit");
    }
    let mut reader = decoder
        .read_info()
        .map_err(|_| "invalid PNG drawing metadata")?;
    if reader
        .info()
        .animation_control
        .is_some_and(|animation| animation.num_frames != 1 || reader.info().frame_control.is_none())
    {
        return Err("drawing requires a single PNG frame");
    }
    let capacity = reader
        .output_buffer_size()
        .filter(|size| *size <= MAX_DECODER_BYTES)
        .ok_or("PNG drawing exceeds the decoded size limit")?;
    let mut bytes = vec![0; capacity];
    let frame = reader
        .next_frame(&mut bytes)
        .map_err(|_| "invalid PNG drawing pixels")?;
    reader
        .finish()
        .map_err(|_| "incomplete or corrupt PNG drawing")?;
    if (frame.width, frame.height) != reader.info().size()
        || frame.color_type == ColorType::Indexed
        || !matches!(frame.bit_depth, BitDepth::Eight | BitDepth::Sixteen)
    {
        return Err("unsupported PNG drawing frame");
    }
    bytes.truncate(frame.buffer_size());
    Ok(Image {
        width: frame.width,
        height: frame.height,
        color: frame.color_type,
        depth: frame.bit_depth,
        bytes,
    })
}

impl Image {
    fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        if x >= self.width || y >= self.height {
            return [0; 4];
        }
        let channels = self.color.samples();
        let size = if self.depth == BitDepth::Sixteen {
            2
        } else {
            1
        };
        let start = (y as usize * self.width as usize + x as usize) * channels * size;
        let sample = |channel: usize| {
            let index = start + channel * size;
            if self.depth == BitDepth::Sixteen && self.color == ColorType::Grayscale {
                u16::from_be_bytes([self.bytes[index], self.bytes[index + 1]]).min(255) as u8
            } else {
                self.bytes[index]
            }
        };
        let (red, green, blue, alpha) = match self.color {
            ColorType::Grayscale => (sample(0), sample(0), sample(0), 255),
            ColorType::GrayscaleAlpha => (sample(0), sample(0), sample(0), sample(1)),
            ColorType::Rgb => (sample(0), sample(1), sample(2), 255),
            ColorType::Rgba => (sample(0), sample(1), sample(2), sample(3)),
            ColorType::Indexed => unreachable!(),
        };
        let premultiply = |value: u8| ((u16::from(value) * u16::from(alpha) + 127) / 255) as u8;
        [
            premultiply(red),
            premultiply(green),
            premultiply(blue),
            alpha,
        ]
    }
}

fn compare(
    before: &Image,
    after: &Image,
    region: Option<Region>,
) -> Result<serde_json::Value, &'static str> {
    let width = before.width.max(after.width);
    let height = before.height.max(after.height);
    let mut area = region.unwrap_or(Region {
        x: 0,
        y: 0,
        width,
        height,
    });
    if area.x >= width || area.y >= height || area.width == 0 || area.height == 0 {
        return Err("the comparison region is outside the drawings");
    }
    area.width = area.width.min(width - area.x);
    area.height = area.height.min(height - area.y);
    let mut count = 0u32;
    let (mut left, mut top, mut right, mut bottom) = (width, height, 0, 0);
    for y in area.y..area.y + area.height {
        for x in area.x..area.x + area.width {
            if before.pixel(x, y) != after.pixel(x, y) {
                count += 1;
                left = left.min(x);
                top = top.min(y);
                right = right.max(x + 1);
                bottom = bottom.max(y + 1);
            }
        }
    }
    let bounds = (count > 0).then(|| Region {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    });
    Ok(
        json!({"unit":"pixel","before_size":[before.width,before.height],
        "after_size":[after.width,after.height],"compared_region":area,
        "changed_pixels":count,"changed_bounds":bounds}),
    )
}

fn initial() -> Result<Vec<u8>, &'static str> {
    let (width, height) = (960, 640);
    let mut bytes = Vec::new();
    {
        let mut encoder = Encoder::new(&mut bytes, width, height);
        encoder.set_color(ColorType::Rgba);
        let mut writer = encoder
            .write_header()
            .map_err(|_| "could not initialize PNG drawing")?;
        writer
            .write_image_data(&vec![0; (width * height * 4) as usize])
            .map_err(|_| "could not encode an empty drawing")?;
        writer
            .finish()
            .map_err(|_| "could not finish an empty drawing")?;
    }
    Ok(bytes)
}

fn read_image(input: &mut impl Read, size: usize) -> Result<Image, &'static str> {
    if size > MAX_BYTES {
        return Err("PNG exceeds the drawing size limit");
    }
    let mut content = vec![0; size];
    input
        .read_exact(&mut content)
        .map_err(|_| "incomplete drawing input")?;
    png(&content)
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let request =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid document codec request")?;
    let response = match request {
        Request::Describe { definition } => {
            let definition: Definition =
                serde_json::from_str(&definition).map_err(|_| "invalid signed document codec")?;
            json!({"codec":definition.codec})
        }
        Request::Initial => json!({"content":STANDARD.encode(initial()?)}),
        Request::Validate { size } => {
            read_image(input, size)?;
            json!({"validated":true})
        }
        Request::Compare {
            before_size,
            after_size,
            region,
        } => {
            let before = read_image(input, before_size)?;
            let after = read_image(input, after_size)?;
            compare(&before, &after, region)?
        }
    };
    send(output, response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_a_complete_png_within_the_drawing_limits() {
        let valid = initial().unwrap();
        let image = png(&valid).unwrap();
        assert_eq!((image.width, image.height), (960, 640));
        assert!(png(&valid[..valid.len() - 12]).is_err());
        let mut corrupt = valid;
        let index = corrupt.len() - 1;
        corrupt[index] ^= 1;
        assert!(png(&corrupt).is_err());
    }

    #[test]
    fn compares_visible_pixels_of_different_dimensions() {
        let image = |width, bytes| Image {
            width,
            height: 1,
            color: ColorType::Rgba,
            depth: BitDepth::Eight,
            bytes,
        };
        let before = image(1, vec![25, 50, 75, 0]);
        let after = image(2, vec![200, 150, 100, 0, 42, 0, 0, 255]);
        let result = compare(&before, &after, None).unwrap();
        assert_eq!(result["changed_pixels"], 1);
        assert_eq!(
            result["changed_bounds"],
            json!({"x":1,"y":0,"width":1,"height":1})
        );
        let left = compare(
            &before,
            &after,
            Some(Region {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            }),
        )
        .unwrap();
        assert!(left["changed_bounds"].is_null());
    }

    #[test]
    fn refuses_animated_drawings_and_corrupt_ancillary_chunks() {
        let mut animated = Vec::new();
        {
            let mut encoder = Encoder::new(&mut animated, 1, 1);
            encoder.set_animated(2, 0).unwrap();
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[0]).unwrap();
            writer.write_image_data(&[255]).unwrap();
            writer.finish().unwrap();
        }
        assert!(png(&animated).is_err());
        let mut metadata = Vec::new();
        {
            let mut encoder = Encoder::new(&mut metadata, 1, 1);
            encoder
                .add_text_chunk("Keyword".into(), "Example".into())
                .unwrap();
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[0]).unwrap();
            writer.finish().unwrap();
        }
        assert!(png(&metadata).is_ok());
        let keyword = metadata
            .windows(7)
            .position(|bytes| bytes == b"Keyword")
            .unwrap();
        metadata[keyword] ^= 1;
        assert!(png(&metadata).is_err());
    }
}
