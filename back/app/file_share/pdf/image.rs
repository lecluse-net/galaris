//! Store a frame per page and discard each decoded frame after compression.
use super::{INVALID, InferenceError};
use flate2::{Compression, write::ZlibEncoder};
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbaImage};
use std::io::{Cursor, Write};

struct Document {
    bytes: Vec<u8>,
    positions: Vec<usize>,
    pages: Vec<(usize, f64, f64)>,
}

impl Document {
    fn new() -> Self {
        Self {
            bytes: b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec(),
            positions: Vec::new(),
            pages: Vec::new(),
        }
    }

    fn object(&mut self, body: &str, data: Option<&[u8]>) -> Result<(), InferenceError> {
        self.positions.push(self.bytes.len());
        writeln!(self.bytes, "{} 0 obj\n{body}", self.positions.len()).map_err(|_| INVALID)?;
        if let Some(data) = data {
            self.bytes.extend_from_slice(b"stream\n");
            self.bytes.extend_from_slice(data);
            self.bytes.extend_from_slice(b"\nendstream\n");
        }
        self.bytes.extend_from_slice(b"endobj\n");
        Ok(())
    }

    fn page(&mut self, image: &RgbaImage) -> Result<(), InferenceError> {
        let (w, h) = image.dimensions();
        let mut stream = ZlibEncoder::new(Vec::new(), Compression::fast());
        let mut row = Vec::with_capacity(w as usize * 3);
        for line in image.rows() {
            row.clear();
            for pixel in line {
                let alpha = u32::from(pixel[3]);
                for &channel in &pixel.0[..3] {
                    row.push(
                        ((u32::from(channel) * alpha + 255 * (255 - alpha) + 127) / 255) as u8,
                    );
                }
            }
            stream.write_all(&row).map_err(|_| INVALID)?;
        }
        let stream = stream.finish().map_err(|_| INVALID)?;
        let frame = self.positions.len() + 1;
        self.object(&format!(
            "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /Length {} >>",
            stream.len()
        ), Some(&stream))?;
        let (width, height) = (w as f64 / 2., h as f64 / 2.);
        let commands = format!("q\n{width} 0 0 {height} 0 0 cm\n/Frame Do\nQ\n");
        self.object(
            &format!("<< /Length {} >>", commands.len()),
            Some(commands.as_bytes()),
        )?;
        self.pages.push((frame, width, height));
        Ok(())
    }

    fn finish(mut self) -> Result<(Vec<u8>, usize), InferenceError> {
        let count = self.pages.len();
        if count == 0 {
            return Err(INVALID);
        }
        let parent = self.positions.len() + count + 1;
        let mut kids = String::new();
        for (frame, width, height) in std::mem::take(&mut self.pages) {
            kids.push_str(&format!("{} 0 R ", self.positions.len() + 1));
            self.object(&format!(
                "<< /Type /Page /Parent {parent} 0 R /MediaBox [0 0 {width} {height}] /Resources << /XObject << /Frame {frame} 0 R >> >> /Contents {} 0 R >>",
                frame + 1
            ), None)?;
        }
        self.object(
            &format!("<< /Type /Pages /Count {count} /Kids [{kids}] >>"),
            None,
        )?;
        self.object(&format!("<< /Type /Catalog /Pages {parent} 0 R >>"), None)?;
        let root = self.positions.len();
        let size = root + 1;
        let xref = self.bytes.len();
        writeln!(self.bytes, "xref\n0 {size}\n0000000000 65535 f ").map_err(|_| INVALID)?;
        for offset in self.positions {
            // A classic PDF cross-reference entry has ten decimal offset digits.
            if offset > 9_999_999_999 {
                return Err(INVALID);
            }
            writeln!(self.bytes, "{offset:010} 00000 n ").map_err(|_| INVALID)?;
        }
        writeln!(
            self.bytes,
            "trailer\n<< /Size {size} /Root {root} 0 R >>\nstartxref\n{xref}\n%%EOF"
        )
        .map_err(|_| INVALID)?;
        Ok((self.bytes, count))
    }
}

fn render(bytes: Vec<u8>) -> Result<(Vec<u8>, usize), InferenceError> {
    let mut reader = ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .map_err(|_| INVALID)?;
    let capacity = crate::core::allocation_capacity();
    let mut limits = image::Limits::no_limits();
    limits.max_alloc = Some(capacity as u64);
    reader.limits(limits.clone());
    let format = reader.format().ok_or(INVALID)?;
    let mut decoder = reader.into_decoder().map_err(|_| INVALID)?;
    let (w, h) = decoder.dimensions();
    if w == 0
        || h == 0
        || decoder.total_bytes() > capacity as u64
        || u64::from(w) * u64::from(h) > capacity as u64 / 4
    {
        return Err(INVALID);
    }
    let mut pdf = Document::new();
    let frames = match format {
        ImageFormat::Png => {
            let png = image::codecs::png::PngDecoder::with_limits(Cursor::new(&bytes), limits)
                .map_err(|_| INVALID)?;
            if png.is_apng().map_err(|_| INVALID)? {
                Some(png.apng().map_err(|_| INVALID)?.into_frames())
            } else {
                None
            }
        }
        ImageFormat::WebP => {
            let webp =
                image::codecs::webp::WebPDecoder::new(Cursor::new(&bytes)).map_err(|_| INVALID)?;
            webp.has_animation().then(|| webp.into_frames())
        }
        _ => None,
    };
    let orientation = decoder.orientation().map_err(|_| INVALID)?;
    if let Some(frames) = frames {
        drop(decoder);
        for frame in frames {
            let mut image = DynamicImage::ImageRgba8(frame.map_err(|_| INVALID)?.into_buffer());
            image.apply_orientation(orientation);
            pdf.page(&image.into_rgba8())?;
        }
    } else {
        let mut image = DynamicImage::from_decoder(decoder).map_err(|_| INVALID)?;
        image.apply_orientation(orientation);
        pdf.page(&image.into_rgba8())?;
    }
    pdf.finish()
}

/// Restrict the subprocess to the verified input descriptor and a raster
/// demuxer. Consume one frame at a time.
async fn additional(bytes: Vec<u8>, format: &str) -> Result<(Vec<u8>, usize), InferenceError> {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
    let input = tokio::task::spawn_blocking(move || crate::core::storage::sealed_file(&bytes))
        .await
        .map_err(|_| InferenceError::Storage)?
        .map_err(|_| InferenceError::Storage)?;
    let mut child = crate::app::audio::codec_command("/usr/bin/ffmpeg")
        .args([
            "-nostdin",
            "-v",
            "error",
            "-threads",
            "1",
            "-protocol_whitelist",
            "fd",
            "-f",
            format,
            "-i",
            "fd:",
            "-map",
            "0:v:0",
            "-an",
            "-sn",
            "-dn",
            "-fps_mode",
            "passthrough",
            "-pix_fmt",
            "rgba",
            "-c:v",
            "pam",
            "-threads",
            "1",
            "-f",
            "image2pipe",
            "pipe:1",
        ])
        .stdin(input)
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| InferenceError::Storage)?;
    let mut output = BufReader::new(child.stdout.take().ok_or(INVALID)?);
    let mut pdf = Document::new();
    let mut line = String::new();
    let capacity = crate::core::allocation_capacity();
    loop {
        line.clear();
        if output.read_line(&mut line).await.map_err(|_| INVALID)? == 0 {
            break;
        }
        if line.trim() != "P7" {
            return Err(INVALID);
        }
        let mut width = 0u32;
        let mut height = 0u32;
        let mut depth = 0u32;
        loop {
            line.clear();
            if output.read_line(&mut line).await.map_err(|_| INVALID)? == 0 {
                return Err(INVALID);
            }
            if line.trim() == "ENDHDR" {
                break;
            }
            if let Some((field, value)) = line.trim().split_once(' ') {
                match field {
                    "WIDTH" => width = value.trim().parse().map_err(|_| INVALID)?,
                    "HEIGHT" => height = value.trim().parse().map_err(|_| INVALID)?,
                    "DEPTH" => depth = value.trim().parse().map_err(|_| INVALID)?,
                    _ => {}
                }
            }
        }
        let size = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .filter(|n| *n > 0 && *n <= capacity && depth == 4)
            .ok_or(INVALID)?;
        let mut data = vec![0; size];
        output.read_exact(&mut data).await.map_err(|_| INVALID)?;
        let image = RgbaImage::from_raw(width, height, data).ok_or(INVALID)?;
        pdf = tokio::task::spawn_blocking(move || {
            pdf.page(&image)?;
            Ok::<_, InferenceError>(pdf)
        })
        .await
        .map_err(|_| InferenceError::Storage)??;
    }
    if !child
        .wait()
        .await
        .map_err(|_| InferenceError::Storage)?
        .success()
    {
        return Err(INVALID);
    }
    pdf.finish()
}

// A GIF can contain several images with no frame delay. Video readers
// may coalesce them at the same timestamp, so read the actual image blocks.
fn gif_pages(bytes: &[u8]) -> Result<(Vec<u8>, usize), InferenceError> {
    let capacity = crate::core::allocation_capacity() as u64;
    let mut options = gif::DecodeOptions::new();
    options.check_frame_consistency(true);
    options.set_color_output(gif::ColorOutput::RGBA);
    options.set_memory_limit(gif::MemoryLimit::Bytes(
        capacity.try_into().map_err(|_| INVALID)?,
    ));
    let mut reader = options.read_info(bytes).map_err(|_| INVALID)?;
    let (width, height) = (u32::from(reader.width()), u32::from(reader.height()));
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > capacity / 4 {
        return Err(INVALID);
    }
    let mut canvas = RgbaImage::new(width, height);
    let mut pdf = Document::new();
    while let Some(frame) = reader.read_next_frame().map_err(|_| INVALID)? {
        let (left, top) = (u32::from(frame.left), u32::from(frame.top));
        let (w, h) = (u32::from(frame.width), u32::from(frame.height));
        if w == 0 || h == 0 || left + w > width || top + h > height {
            return Err(INVALID);
        }
        let previous = (frame.dispose == gif::DisposalMethod::Previous).then(|| canvas.clone());
        for (i, rgba) in frame.buffer.chunks_exact(4).enumerate() {
            if rgba[3] != 0 {
                canvas.put_pixel(
                    left + i as u32 % w,
                    top + i as u32 / w,
                    image::Rgba([rgba[0], rgba[1], rgba[2], rgba[3]]),
                );
            }
        }
        pdf.page(&canvas)?;
        if let Some(previous) = previous {
            canvas = previous;
        } else if frame.dispose == gif::DisposalMethod::Background {
            for y in top..top + h {
                for x in left..left + w {
                    canvas.put_pixel(x, y, image::Rgba([0; 4]));
                }
            }
        }
    }
    pdf.finish()
}

pub(super) async fn encode(bytes: Vec<u8>) -> Result<(Vec<u8>, usize), InferenceError> {
    match image::guess_format(&bytes) {
        Ok(ImageFormat::Gif) => tokio::task::spawn_blocking(move || gif_pages(&bytes))
            .await
            .map_err(|_| InferenceError::Storage)?,
        Ok(ImageFormat::Bmp) => additional(bytes, "bmp_pipe").await,
        Ok(ImageFormat::Tiff) => additional(bytes, "tiff_pipe").await,
        _ => tokio::task::spawn_blocking(move || render(bytes))
            .await
            .map_err(|_| InferenceError::Storage)?,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::image::pdf::page_count;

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

        let mut png = Cursor::new(Vec::new());
        DynamicImage::new_rgb8(28_001, 1)
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        let (pdf, count) = encode(png.into_inner()).await.unwrap();
        assert_eq!(count, 1);
        assert_eq!(page_count(&pdf).await.unwrap(), 1);
    }
}
