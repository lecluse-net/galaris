//! Portable personal library icons, rendered by clients as standalone images.

use std::{collections::BTreeSet, io::Cursor, process::Stdio, sync::LazyLock};

use base64::{
    Engine as _, alphabet,
    engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig},
};
use image::{ImageFormat, ImageReader, Limits};
use regex::Regex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{ApiError, invalid};

const SVG_NS: &str = "http://www.w3.org/2000/svg";
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
);
// The catalogue uses deterministic gzip -n -9 compression.
static BUILTIN: LazyLock<BTreeSet<String>> = LazyLock::new(|| {
    serde_json::from_reader(flate2::read::GzDecoder::new(
        include_bytes!("icon_catalog.json.gz").as_slice(),
    ))
    .expect("valid personal icon catalogue")
});
static LEGACY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^/tag-icons/(?:openmoji|fluent)/([0-9A-F]+(?:-[0-9A-F]+)*)\.svg$").unwrap()
});
static IMAGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)^data:image/([\w.+-]+);base64,(.*)$").unwrap());
static CSS_URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)url\s*\(").unwrap());
static LOCAL_URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^url\(#[\w.-]+\)$").unwrap());

enum Checked {
    Icon(String),
    Portable {
        raw: Vec<u8>,
        demuxer: Option<&'static str>,
        retain_media: Option<&'static str>,
    },
}

pub(in crate::app::document) async fn validated(
    value: Option<String>,
) -> Result<Option<String>, ApiError> {
    let Some(value) = value else { return Ok(None) };
    match tokio::task::spawn_blocking(move || check(value))
        .await
        .map_err(|_| ApiError::internal())??
    {
        Checked::Icon(icon) => Ok(Some(icon)),
        Checked::Portable {
            raw,
            demuxer,
            retain_media,
        } => {
            let original = retain_media.map(|media| data_url(media, &raw));
            let png = decode_portable(raw, demuxer).await?;
            Ok(Some(
                original.unwrap_or_else(|| data_url("image/png", &png)),
            ))
        }
    }
}

fn data_url(media: &str, data: &[u8]) -> String {
    format!("data:{media};base64,{}", BASE64.encode(data))
}

fn check(mut value: String) -> Result<Checked, ApiError> {
    if let Some(legacy) = LEGACY.captures(&value) {
        let emoji = legacy[1]
            .split('-')
            .filter(|part| *part != "FE0F")
            .collect::<Vec<_>>()
            .join("-");
        value = format!("emoji:{emoji}");
    }
    if BUILTIN.contains(&value) {
        return Ok(Checked::Icon(value));
    }
    let parts = IMAGE
        .captures(&value)
        .ok_or_else(|| invalid("Expected a local icon or an image"))?;
    let raw = BASE64
        .decode(&parts[2])
        .map_err(|_| invalid("Invalid image encoding"))?;
    if &parts[1] == "svg+xml" {
        svg(&raw)?;
        return Ok(Checked::Icon(value));
    }
    if let Ok(format @ (ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP)) =
        image::guess_format(&raw)
    {
        let mut reader = ImageReader::with_format(Cursor::new(&raw), format);
        let mut limits = Limits::no_limits();
        limits.max_alloc = Some(crate::core::allocation_capacity() as u64);
        reader.limits(limits);
        reader.decode().map_err(|_| unsupported())?;
        return Ok(Checked::Icon(data_url(format.to_mime_type(), &raw)));
    }
    if raw.starts_with(b"GIF87a") || raw.starts_with(b"GIF89a") {
        let mut options = gif::DecodeOptions::new();
        options.set_memory_limit(gif::MemoryLimit::Bytes(
            (crate::core::allocation_capacity() as u64)
                .try_into()
                .map_err(|_| unsupported())?,
        ));
        let mut reader = options
            .read_info(raw.as_slice())
            .map_err(|_| unsupported())?;
        if reader.width() == 0 || reader.height() == 0 {
            return Err(unsupported());
        }
        reader
            .read_next_frame()
            .map_err(|_| unsupported())?
            .ok_or_else(unsupported)?;
        return Ok(Checked::Icon(data_url("image/gif", &raw)));
    }
    // The pinned runtime already ships ffmpeg. Never let a user-supplied
    // MIME type select its demuxer. Only sniff supported in-memory formats.
    let (demuxer, retain_media) = match raw.as_slice() {
        // Netpbm plain (P1–P3) and binary (P4–P6) share the same codecs.
        [b'P', b'1' | b'4', sep, ..] if sep.is_ascii_whitespace() => ("pbm_pipe", None),
        [b'P', b'2' | b'5', sep, ..] if sep.is_ascii_whitespace() => ("pgm_pipe", None),
        [b'P', b'3' | b'6', sep, ..] if sep.is_ascii_whitespace() => ("ppm_pipe", None),
        // A short PAM header can be below FFmpeg's automatic probe score.
        [b'P', b'7', sep, ..] if sep.is_ascii_whitespace() => ("pam_pipe", None),
        [b'I', b'I', 42, 0, ..] | [b'M', b'M', 0, 42, ..] => ("tiff_pipe", None),
        [b'B', b'M', ..] => ("bmp_pipe", Some("image/bmp")),
        [0, 0, 1, 0, ..] => ("ico", Some("image/vnd.microsoft.icon")),
        [
            _,
            _,
            _,
            _,
            b'f',
            b't',
            b'y',
            b'p',
            b'a',
            b'v',
            b'i',
            b'f',
            ..,
        ] => ("mov", Some("image/avif")),
        _ => {
            return Ok(Checked::Portable {
                raw,
                demuxer: None,
                retain_media: None,
            });
        }
    };
    Ok(Checked::Portable {
        raw,
        demuxer: Some(demuxer),
        retain_media,
    })
}

fn unsupported() -> ApiError {
    invalid("Invalid or unsupported image")
}

fn svg(raw: &[u8]) -> Result<(), ApiError> {
    let source = std::str::from_utf8(raw).map_err(|_| invalid("Invalid SVG encoding"))?;
    let folded = source.to_ascii_lowercase();
    if ["<!doctype", "<!entity", "<?xml-stylesheet"]
        .iter()
        .any(|marker| folded.contains(marker))
    {
        return Err(invalid(
            "SVG must not load entities or external stylesheets",
        ));
    }
    let parsed = roxmltree::Document::parse(source).map_err(|_| invalid("Invalid SVG"))?;
    let root = parsed.root_element();
    if root.tag_name().namespace() != Some(SVG_NS) || root.tag_name().name() != "svg" {
        return Err(invalid("Expected an SVG root"));
    }
    const FORBIDDEN: &[&str] = &[
        "script",
        "foreignObject",
        "image",
        "animate",
        "animateMotion",
        "animateTransform",
        "set",
        "style",
    ];
    for node in root.descendants().filter(roxmltree::Node::is_element) {
        if node.tag_name().namespace() != Some(SVG_NS)
            || FORBIDDEN.contains(&node.tag_name().name())
        {
            return Err(invalid("SVG contains active or external content"));
        }
        for attribute in node.attributes() {
            let name = attribute.name().to_ascii_lowercase();
            let value = attribute.value();
            if name.starts_with("on")
                || matches!(name.as_str(), "style" | "base")
                || (name == "href" && !value.starts_with('#'))
                || (CSS_URL.is_match(value) && !LOCAL_URL.is_match(value))
            {
                return Err(invalid("SVG references must stay inside the image"));
            }
        }
    }
    Ok(())
}

async fn decode_portable(raw: Vec<u8>, demuxer: Option<&'static str>) -> Result<Vec<u8>, ApiError> {
    let mut cmd = crate::app::audio::codec_command("/usr/bin/ffmpeg");
    cmd.args([
        "-nostdin",
        "-v",
        "error",
        "-threads",
        "1",
        "-filter_threads",
        "1",
        "-protocol_whitelist",
        "pipe",
    ]);
    if let Some(format) = demuxer {
        cmd.args(["-f", format]);
    } else {
        // Discover single-image decoders in the installed FFmpeg. Never let
        // probing select a playlist, external protocol or active SVG parser.
        let formats = crate::app::audio::codec_command("/usr/bin/ffmpeg")
            .args(["-hide_banner", "-demuxers"])
            .stdin(Stdio::null())
            .output()
            .await
            .map_err(|_| unsupported())?;
        let image_formats = String::from_utf8_lossy(&formats.stdout)
            .lines()
            .filter_map(|line| line.split_whitespace().nth(1))
            .filter(|name| name.ends_with("_pipe") && *name != "svg_pipe")
            .collect::<Vec<_>>()
            .join(",");
        if !formats.status.success() || image_formats.is_empty() {
            return Err(unsupported());
        }
        cmd.args(["-format_whitelist", &image_formats]);
    }
    // The image demuxers must receive the full packet; TIFF may have its
    // directory after image data and the request provides exactly one file.
    if demuxer.is_none_or(|name| name.ends_with("_pipe")) {
        cmd.arg("-frame_size").arg(raw.len().to_string());
    }
    let mut child = cmd
        .args([
            "-i",
            "pipe:0",
            "-map",
            "0:v:0",
            "-frames:v",
            "1",
            "-threads",
            "1",
            "-c:v",
            "png",
            "-f",
            "image2pipe",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| unsupported())?;
    let mut stdin = child.stdin.take().ok_or_else(unsupported)?;
    let mut stdout = child.stdout.take().ok_or_else(unsupported)?;
    let write = async move {
        // Some multipage consumable formats stop reading after the first
        // frame. The child's successful decode decides that case.
        if let Err(error) = stdin.write_all(&raw).await {
            if error.kind() != std::io::ErrorKind::BrokenPipe {
                return Err(unsupported());
            }
        }
        Ok(())
    };
    let read = async move {
        let mut png = Vec::new();
        stdout
            .read_to_end(&mut png)
            .await
            .map_err(|_| unsupported())?;
        Ok(png)
    };
    let (_, png) = tokio::try_join!(write, read)?;
    if !child.wait().await.map_err(|_| unsupported())?.success()
        || !png.starts_with(b"\x89PNG\r\n\x1a\n")
    {
        return Err(unsupported());
    }
    Ok(png)
}

#[test]
fn svg_node_count_does_not_hide_late_external_references() {
    let source = format!(r#"<svg xmlns="{SVG_NS}">{}</svg>"#, "<g/>".repeat(100_001));
    assert!(svg(source.as_bytes()).is_ok());
    let unsafe_svg = source.replace("</svg>", r#"<use href="https://invalid.example/"/></svg>"#);
    assert!(svg(unsafe_svg.as_bytes()).is_err());
}

#[tokio::test]
async fn netpbm_icons_preserve_pixels_and_reject_truncated_input() {
    let white = [255, 255, 255];
    let red = [255, 0, 0];
    let cases: &[(&[u8], [u8; 3])] = &[
        (b"P1\n1 1\n0\n", white),
        (b"P2\n1 1\n255\n255\n", white),
        (b"P3\n1 1\n255\n255 0 0\n", red),
        (b"P4\n1 1\n\x00", white),
        (b"P5\n1 1\n255\n\xff", white),
        (b"P6\n1 1\n255\n\xff\x00\x00", red),
        (
            b"P7\nWIDTH 1\nHEIGHT 1\nDEPTH 3\nMAXVAL 255\nTUPLTYPE RGB\nENDHDR\n\xff\x00\x00",
            red,
        ),
    ];
    for &(raw, expected) in cases {
        let value = validated(Some(data_url("image/octet-stream", raw)))
            .await
            .unwrap()
            .unwrap();
        let png = BASE64.decode(value.strip_prefix("data:image/png;base64,").unwrap()).unwrap();
        let pixels = image::load_from_memory_with_format(&png, ImageFormat::Png).unwrap().to_rgb8();
        assert_eq!(pixels.dimensions(), (1, 1));
        assert_eq!(pixels.get_pixel(0, 0).0, expected);
    }
    let truncated = data_url("image/x-portable-pixmap", b"P6\n1 1\n255\n\xff");
    assert!(validated(Some(truncated)).await.is_err());
}
