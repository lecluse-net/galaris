//! Validate the same portable, inert Service icon formats as the HTTP API.

use std::{collections::HashSet, io::Cursor};

use base64::{
    Engine as _, alphabet,
    engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig},
};
use png::{DecodeOptions, Decoder, Limits};
use serde_json::Value;
use xml::reader::{ParserConfig, XmlEvent};

use super::{Fields, INVALID, Result, check, length};

const MAX_BYTES: usize = 131_072;
const MAX_SIDE: u32 = 1024;
const MAX_FRAMES: usize = 100;
const SVG_NS: &str = "http://www.w3.org/2000/svg";
const SVG_TAGS: &[&str] = &[
    "svg",
    "g",
    "path",
    "circle",
    "rect",
    "ellipse",
    "line",
    "polyline",
    "polygon",
    "defs",
    "linearGradient",
    "radialGradient",
    "stop",
    "clipPath",
    "title",
    "desc",
];
const SVG_ATTRIBUTES: &[&str] = &[
    "viewBox",
    "width",
    "height",
    "fill",
    "fill-rule",
    "fill-opacity",
    "stroke",
    "stroke-width",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-opacity",
    "opacity",
    "d",
    "cx",
    "cy",
    "r",
    "rx",
    "ry",
    "x",
    "y",
    "x1",
    "x2",
    "y1",
    "y2",
    "points",
    "transform",
    "id",
    "offset",
    "stop-color",
    "stop-opacity",
    "gradientUnits",
    "gradientTransform",
    "clip-rule",
    "version",
    "preserveAspectRatio",
    "role",
    "aria-label",
];
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
);

pub(super) fn validate(value: &Value) -> Result<()> {
    let fields = Fields::new(value)?;
    fields.only(&["media_type", "encoding", "data"])?;
    let media_type = fields.text("media_type")?;
    let data = fields.text("data")?;
    length(data, 1, MAX_BYTES * 2)?;
    let decoded;
    let image = match fields.text("encoding")? {
        "text" if media_type == "image/svg+xml" => data.as_bytes(),
        "base64" => {
            decoded = BASE64.decode(data).map_err(|_| INVALID)?;
            &decoded
        }
        _ => return Err(INVALID),
    };
    check(image.len() <= MAX_BYTES)?;
    match media_type {
        "image/svg+xml" => svg(image),
        "image/png" => png(image),
        "image/gif" => gif(image),
        _ => Err(INVALID),
    }
}

fn svg(image: &[u8]) -> Result<()> {
    // Disallow declarations and entities in both ASCII-compatible and UTF-16 input.
    check(
        !image.windows(2).any(|bytes| bytes == b"<!")
            && !image
                .windows(4)
                .any(|bytes| bytes == b"<\0!\0" || bytes == b"\0<\0!"),
    )?;
    let mut have_root = false;
    let reader = ParserConfig::new()
        .allow_multiple_root_elements(false)
        .max_attributes(40);
    for event in reader.create_reader(image) {
        match event.map_err(|_| INVALID)? {
            XmlEvent::StartElement {
                name, attributes, ..
            } => {
                if !have_root {
                    check(name.local_name == "svg")?;
                    have_root = true;
                }
                check(
                    name.namespace.as_deref().is_none_or(|ns| ns == SVG_NS)
                        && SVG_TAGS.contains(&name.local_name.as_str()),
                )?;
                let mut seen = HashSet::new();
                for attribute in &attributes {
                    let value = attribute.value.to_ascii_lowercase();
                    check(
                        attribute.name.namespace.is_none()
                            && SVG_ATTRIBUTES.contains(&attribute.name.local_name.as_str())
                            && seen.insert(&attribute.name.local_name)
                            && !["url(", "javascript:", "data:"]
                                .iter()
                                .any(|marker| value.contains(marker)),
                    )?;
                }
            }
            XmlEvent::Doctype { .. } | XmlEvent::CData(_) | XmlEvent::Comment(_) => {
                return Err(INVALID);
            }
            _ => {}
        }
    }
    check(have_root)
}

fn png(image: &[u8]) -> Result<()> {
    let mut options = DecodeOptions::default();
    options.set_ignore_text_chunk(true);
    options.set_ignore_iccp_chunk(true);
    options.set_ignore_checksums(false);
    options.set_skip_ancillary_crc_failures(false);
    let mut decoder = Decoder::new_with_options(Cursor::new(image), options);
    decoder.set_limits(Limits {
        bytes: 16 * 1024 * 1024,
    });
    let header = decoder.read_header_info().map_err(|_| INVALID)?;
    check(header.width <= MAX_SIDE && header.height <= MAX_SIDE)?;
    let mut reader = decoder.read_info().map_err(|_| INVALID)?;
    if let Some(animation) = reader.info().animation_control {
        let poster = u32::from(reader.info().frame_control.is_none());
        check(animation.num_frames <= MAX_FRAMES as u32 - poster)?;
    }
    reader.finish().map_err(|_| INVALID)
}

fn gif(image: &[u8]) -> Result<()> {
    let mut options = gif::DecodeOptions::new();
    options.skip_frame_decoding(true);
    let mut reader = options.read_info(image).map_err(|_| INVALID)?;
    check(u32::from(reader.width()) <= MAX_SIDE && u32::from(reader.height()) <= MAX_SIDE)?;
    let mut frames = 0;
    while let Some(frame) = reader.read_next_frame().map_err(|_| INVALID)? {
        frames += 1;
        // Frame offsets can extend the reported logical canvas in GIF readers.
        check(
            frames <= MAX_FRAMES
                && u32::from(frame.left) + u32::from(frame.width) <= MAX_SIDE
                && u32::from(frame.top) + u32::from(frame.height) <= MAX_SIDE,
        )?;
    }
    check(frames > 0)
}
