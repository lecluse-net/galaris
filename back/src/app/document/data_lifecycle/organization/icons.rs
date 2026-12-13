//! Portable personal library icons, rendered by clients as standalone images.

use std::{collections::BTreeSet, io::Cursor, process::Stdio, sync::LazyLock, time::Duration};

use base64::{
    Engine as _, alphabet,
    engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig},
};
use image::{ImageFormat, ImageReader, Limits};
use regex::Regex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{ApiError, invalid};

pub(super) const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_PIXELS: u64 = 32_000_000;
const SVG_NS: &str = "http://www.w3.org/2000/svg";
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
);
// Deterministic gzip -n -9 of back-python/app/document/icon_catalog.json. The Rust
// image build context is self-contained; keep this catalogue byte-identical.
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
        demuxer: &'static str,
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
    if raw.len() > MAX_BYTES {
        return Err(invalid("Dataset icon exceeds its image limit"));
    }
    if &parts[1] == "svg+xml" {
        svg(&raw)?;
        return Ok(Checked::Icon(value));
    }
    if let Ok(format @ (ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP)) =
        image::guess_format(&raw)
    {
        let reader = ImageReader::with_format(Cursor::new(&raw), format);
        let (width, height) = reader.into_dimensions().map_err(|_| unsupported())?;
        pixel_limit(width, height)?;
        let mut reader = ImageReader::with_format(Cursor::new(&raw), format);
        let mut limits = Limits::default();
        limits.max_alloc = Some(128 * 1024 * 1024);
        reader.limits(limits);
        reader.decode().map_err(|_| unsupported())?;
        return Ok(Checked::Icon(data_url(format.to_mime_type(), &raw)));
    }
    if raw.starts_with(b"GIF87a") || raw.starts_with(b"GIF89a") {
        let mut reader = gif::DecodeOptions::new()
            .read_info(raw.as_slice())
            .map_err(|_| unsupported())?;
        pixel_limit(reader.width().into(), reader.height().into())?;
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
        _ => return Err(unsupported()),
    };
    Ok(Checked::Portable {
        raw,
        demuxer,
        retain_media,
    })
}

fn unsupported() -> ApiError {
    invalid("Invalid or unsupported image")
}

fn pixel_limit(width: u32, height: u32) -> Result<(), ApiError> {
    let pixels = u64::from(width) * u64::from(height);
    if (1..=MAX_PIXELS).contains(&pixels) {
        Ok(())
    } else {
        Err(unsupported())
    }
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
    let parsed = roxmltree::Document::parse_with_options(
        source,
        roxmltree::ParsingOptions {
            nodes_limit: 100_000,
            ..Default::default()
        },
    )
    .map_err(|_| invalid("Invalid SVG"))?;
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

async fn decode_portable(raw: Vec<u8>, demuxer: &'static str) -> Result<Vec<u8>, ApiError> {
    let mut cmd = tokio::process::Command::new("ffmpeg");
    cmd.args([
        "-nostdin",
        "-v",
        "error",
        "-max_alloc",
        "134217728",
        "-threads",
        "1",
        "-filter_threads",
        "1",
        "-protocol_whitelist",
        "pipe",
        "-max_pixels",
        "32000000",
        "-f",
        demuxer,
    ]);
    // The image demuxers must receive the full packet; TIFF may have its
    // directory after image data and the request provides exactly one file.
    if matches!(demuxer, "tiff_pipe" | "bmp_pipe" | "pbm_pipe" | "pgm_pipe" | "ppm_pipe") {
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
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| unsupported())?;
    let mut stdin = child.stdin.take().ok_or_else(unsupported)?;
    let stdout = child.stdout.take().ok_or_else(unsupported)?;
    tokio::time::timeout(Duration::from_secs(8), async move {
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
                .take((MAX_BYTES + 1) as u64)
                .read_to_end(&mut png)
                .await
                .map_err(|_| unsupported())?;
            if png.len() > MAX_BYTES {
                return Err(unsupported());
            }
            Ok(png)
        };
        let (_, png) = tokio::try_join!(write, read)?;
        if !child.wait().await.map_err(|_| unsupported())?.success()
            || !png.starts_with(b"\x89PNG\r\n\x1a\n")
        {
            return Err(unsupported());
        }
        Ok(png)
    })
    .await
    .map_err(|_| unsupported())?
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
