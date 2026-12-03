//! Raster admission for Document attachments. Originals are never transcoded.

use std::{
    collections::HashMap,
    fs,
    io::{self, BufRead, Cursor, Read, Seek, SeekFrom},
};

use image::{ImageDecoder, ImageError, ImageFormat, ImageReader, Limits, error::LimitErrorKind};

const MAX_SIDE: u32 = 16_000;
const MAX_PIXELS: u64 = 40_000_000;
const DEFAULT_TYPE: &str = "application/octet-stream";

/// Read the same system registry used by the historical form for extension
/// types. Deployment packages the registry as data, not a Python runtime.
pub struct MimeCatalogue(HashMap<String, String>);

impl MimeCatalogue {
    pub fn from_distribution() -> Result<Self, String> {
        let contents = fs::read_to_string("/etc/mime.types")
            .map_err(|error| format!("read the Document attachment MIME catalogue: {error}"))?;
        let mut types = HashMap::new();
        for line in contents.lines() {
            let mut fields = line.split('#').next().unwrap_or_default().split_whitespace();
            if let Some(media) = fields.next() {
                for extension in fields {
                    types.insert(extension.to_owned(), media.to_owned());
                }
            }
        }
        if types.is_empty() {
            return Err("The Document attachment MIME catalogue is empty".to_owned());
        }
        Ok(Self(types))
    }

    fn guess(&self, name: &str) -> &str {
        let Some((stem, ext)) = extension(name) else {
            return DEFAULT_TYPE;
        };
        let lower = ext.to_ascii_lowercase();
        let extension = match lower.as_str() {
            "svgz" => "svg",
            "tgz" | "taz" | "tz" | "tbz2" | "txz" => "tar",
            _ if matches!(ext, "gz" | "Z" | "bz2" | "xz" | "br") => {
                match extension(stem) {
                    Some((_, ext)) => ext,
                    None => return DEFAULT_TYPE,
                }
            }
            _ => ext,
        };
        self.0
            .get(extension)
            .or_else(|| self.0.get(&extension.to_ascii_lowercase()))
            .map(String::as_str)
            .unwrap_or(DEFAULT_TYPE)
    }

    /// Validate the complete, size-bounded staged resource. Non-raster formats
    /// need only the historical first block signature check.
    pub fn attachment_type(
        &self,
        source: &mut (impl BufRead + Seek),
        filename: &str,
        declared: Option<&str>,
    ) -> Result<String, ContentError> {
        source.seek(SeekFrom::Start(0)).map_err(ContentError::Read)?;
        let mut prefix = Vec::new();
        (&mut *source)
            .take(8192)
            .read_to_end(&mut prefix)
            .map_err(ContentError::Read)?;
        let start = prefix
            .iter()
            .position(|byte| !matches!(byte, b' ' | b'\t' | b'\x0b' | b'\x0c' | b'\n' | b'\r'))
            .unwrap_or(prefix.len());
        let prefix = prefix[start..].to_ascii_lowercase();
        let guessed = self.guess(filename);
        let media = declared
            .filter(|value| !value.is_empty())
            .unwrap_or(guessed)
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let fallback = guessed.to_ascii_lowercase();
        let media = if media == DEFAULT_TYPE { &fallback } else { &media }.as_str();
        Ok(if source_extension(filename) {
            if guessed == DEFAULT_TYPE || ["image/", "audio/", "video/"].iter().any(|kind| guessed.starts_with(kind)) {
                "text/plain".to_owned()
            } else {
                guessed.to_owned()
            }
        } else if source_mime(media) {
            media.to_owned()
        } else if prefix.starts_with(b"#!") && media != "application/x-msdownload" {
            "text/plain".to_owned()
        } else if matches!(media, "text/html" | "application/xhtml+xml")
            || prefix.starts_with(b"<!doctype html")
            || prefix.starts_with(b"<html")
        {
            "text/html".to_owned()
        } else if media == "image/svg+xml" {
            media.to_owned()
        } else if media == "application/x-msdownload"
            || [b"<script".as_slice(), b"#!", b"<svg"]
                .iter()
                .any(|marker| prefix.starts_with(marker))
            || (prefix.starts_with(b"<?xml") && prefix.windows(4).any(|window| window == b"<svg"))
        {
            return Err(ContentError::Active);
        } else if media.starts_with("image/") {
            validate_raster(source, media)
                .map_err(ContentError::Raster)?
                .to_owned()
        } else {
            media.to_owned()
        })
    }
}

fn extension(name: &str) -> Option<(&str, &str)> {
    let (stem, extension) = name.rsplit_once('.')?;
    stem.bytes().any(|byte| byte != b'.').then_some((stem, extension))
}

fn source_extension(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == "dockerfile"
        || name == ".env"
        || name.starts_with("dockerfile.")
        || name.starts_with(".env.")
        || matches!(
            extension(&name).map(|(_, ext)| ext),
            Some("js" | "mjs" | "cjs" | "jsx" | "ts" | "mts" | "cts" | "tsx"
                | "py" | "pyi" | "pyw" | "sh" | "bash" | "zsh" | "fish"
                | "vue" | "svelte" | "css" | "scss" | "less"
                | "sql" | "json" | "jsonl" | "ipynb" | "yaml" | "yml" | "xml" | "xsd" | "xsl"
                | "ini" | "toml" | "conf" | "diff" | "patch" | "env")
        )
}

fn source_mime(media: &str) -> bool {
    matches!(
        media,
        "application/javascript" | "text/javascript" | "application/ecmascript" | "text/ecmascript"
            | "application/x-javascript" | "application/typescript" | "text/typescript"
            | "application/x-sh" | "application/x-shellscript" | "text/x-shellscript" | "application/x-csh"
            | "text/x-python" | "application/x-python" | "application/x-httpd-php" | "text/x-php" | "text/css"
    )
}

#[derive(Debug)]
pub enum ContentError {
    Read(io::Error),
    Active,
    Raster(RasterError),
}

#[derive(Debug)]
pub enum RasterError {
    Invalid,
    Unsupported,
    MimeMismatch,
    Read(io::Error),
}

impl RasterError {
    pub fn detail(&self) -> &'static str {
        match self {
            Self::Invalid => "Invalid raster attachment.",
            Self::Unsupported => "Unsupported image format or dimensions.",
            Self::MimeMismatch => "Image MIME does not match decoded content.",
            Self::Read(_) => "The prepared attachment could not be read.",
        }
    }
}

/// Verify an already size-bounded upload using the displayed raster dimensions.
/// Like the historical attachment validator this inspects the image/container
/// before any pixel decoding. PNG additionally verifies the chunk checksums.
/// The byte stream is left unchanged, with the original first byte selected
/// again after admission.
pub fn validate_raster(
    source: &mut (impl BufRead + Seek),
    declared_media_type: &str,
) -> Result<&'static str, RasterError> {
    source.seek(SeekFrom::Start(0)).map_err(read_failure)?;
    let mut prefix = [0; 16];
    let size = io::copy(
        &mut (&mut *source).take(16),
        &mut Cursor::new(&mut prefix[..]),
    )
    .map_err(read_failure)? as usize;
    source.seek(SeekFrom::Start(0)).map_err(read_failure)?;
    let format = if prefix.starts_with(b"MM\0+") || prefix.starts_with(b"II+\0") {
        ImageFormat::Tiff
    } else {
        image::guess_format(&prefix[..size]).map_err(|_| RasterError::Invalid)?
    };
    let detected = match format {
        ImageFormat::Png => "image/png",
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::WebP => "image/webp",
        ImageFormat::Gif => "image/gif",
        ImageFormat::Tiff => "image/tiff",
        _ => return Err(RasterError::Unsupported),
    };
    match format {
        ImageFormat::Png => png_structure(source)?,
        ImageFormat::Gif => gif_dimensions(source)?,
        ImageFormat::Tiff => {
            // Read the first IFD without imposing the RGB conversion limits of
            // a general-purpose pixel decoder (e.g. on palette TIFFs).
            let mut reader = tiff::decoder::Decoder::new(&mut *source).map_err(tiff_failure)?;
            let (width, height) = reader.dimensions().map_err(tiff_failure)?;
            check_dimensions(width, height)?;
        }
        _ => {
            let mut reader = ImageReader::with_format(&mut *source, format);
            let mut limits = Limits::default();
            limits.max_image_width = Some(MAX_SIDE);
            limits.max_image_height = Some(MAX_SIDE);
            reader.limits(limits);
            let decoder = reader.into_decoder().map_err(decoder_failure)?;
            let (width, height) = decoder.dimensions();
            check_dimensions(width, height)?;
        }
    }
    let declared = declared_media_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim();
    if !declared.eq_ignore_ascii_case(detected) {
        return Err(RasterError::MimeMismatch);
    }
    source.seek(SeekFrom::Start(0)).map_err(read_failure)?;
    Ok(detected)
}

fn check_dimensions(width: u32, height: u32) -> Result<(), RasterError> {
    if width == 0 || height == 0 {
        return Err(RasterError::Invalid);
    }
    if width > MAX_SIDE || height > MAX_SIDE || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(RasterError::Unsupported);
    }
    Ok(())
}

fn read_failure(error: io::Error) -> RasterError {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        RasterError::Invalid
    } else {
        RasterError::Read(error)
    }
}

fn decoder_failure(error: ImageError) -> RasterError {
    match error {
        ImageError::Limits(error) if error.kind() == LimitErrorKind::DimensionError => {
            RasterError::Unsupported
        }
        ImageError::IoError(error) => read_failure(error),
        _ => RasterError::Invalid,
    }
}

fn png_structure(source: &mut (impl BufRead + Seek)) -> Result<(), RasterError> {
    {
        let mut decoder = png::Decoder::new(&mut *source);
        // Text and profile metadata are left intact on disk. They do not need
        // to be inflated just to decide whether to retain the upload.
        decoder.set_ignore_text_chunk(true);
        decoder.set_ignore_iccp_chunk(true);
        let info = decoder.read_header_info().map_err(png_failure)?;
        check_dimensions(info.width, info.height)?;
        decoder.read_info().map_err(png_failure)?;
    }
    source.seek(SeekFrom::Start(8)).map_err(read_failure)?;
    let mut buffer = [0; 8192];
    loop {
        let mut header = [0; 8];
        source.read_exact(&mut header).map_err(read_failure)?;
        let kind = &header[4..];
        if kind == b"IEND" {
            // Pillow's structural verification ends at the IEND header.
            return Ok(());
        }
        let mut remaining = u32::from_be_bytes(header[..4].try_into().unwrap());
        let mut checksum = crc32fast::Hasher::new();
        checksum.update(kind);
        while remaining != 0 {
            let count = (remaining as usize).min(buffer.len());
            source
                .read_exact(&mut buffer[..count])
                .map_err(read_failure)?;
            checksum.update(&buffer[..count]);
            remaining -= count as u32;
        }
        let mut stored = [0; 4];
        source.read_exact(&mut stored).map_err(read_failure)?;
        if checksum.finalize() != u32::from_be_bytes(stored) {
            return Err(RasterError::Invalid);
        }
    }
}

fn png_failure(error: png::DecodingError) -> RasterError {
    match error {
        png::DecodingError::IoError(error) => read_failure(error),
        _ => RasterError::Invalid,
    }
}

fn gif_dimensions(source: &mut impl Read) -> Result<(), RasterError> {
    let mut options = gif::DecodeOptions::new();
    options.skip_frame_decoding(true);
    let mut reader = options
        .read_info(source)
        .map_err(|_| RasterError::Invalid)?;
    let width = u32::from(reader.width());
    let height = u32::from(reader.height());
    let frame = reader
        .next_frame_info()
        .map_err(|_| RasterError::Invalid)?
        .ok_or(RasterError::Invalid)?;
    // GIFs may expand their logical canvas to include the first image.
    check_dimensions(
        width.max(u32::from(frame.left) + u32::from(frame.width)),
        height.max(u32::from(frame.top) + u32::from(frame.height)),
    )
}

fn tiff_failure(error: tiff::TiffError) -> RasterError {
    match error {
        tiff::TiffError::IoError(error) => read_failure(error),
        _ => RasterError::Invalid,
    }
}

#[cfg(test)]
#[path = "attachment_media_tests.rs"]
mod tests;
