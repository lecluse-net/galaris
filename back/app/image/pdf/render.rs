//! Render a single physical PDF page in a cancellable child without named files.

use std::{
    fs::File,
    io::{Seek, SeekFrom},
    process::Stdio,
};

use image::{ImageFormat, ImageReader};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

use super::Error;

const PDF_DPI: u32 = 144;

pub(super) struct Rendered {
    pub png: Vec<u8>,
    pub pages: u32,
    pub width: u32,
    pub height: u32,
}

/// A sealed anonymous descriptor gives Poppler a seekable snapshot without
/// letting it reopen the original file or making caller paths CLI arguments.
fn snapshot(bytes: &[u8]) -> Result<File, Error> {
    if !bytes.starts_with(b"%PDF-") {
        return Err(Error::InvalidPdf);
    }
    crate::core::storage::sealed_file(bytes).map_err(|_|Error::Unavailable)
}

/// The metadata count and Poppler separators must agree before the caller
/// can report complete page coverage. Empty pages retain their ordinal.
pub(crate) async fn extract_text(
    bytes: Vec<u8>,
    cancel: &CancellationToken,
) -> Result<Vec<String>, Error> {
    let _slot = tokio::select! {
        _=cancel.cancelled()=>return Err(Error::Cancelled),
        slot=super::ACTIVE_RENDERERS.acquire()=>slot.map_err(|_|Error::Unavailable)?,
    };
    let mut source = tokio::task::spawn_blocking(move || snapshot(&bytes))
        .await
        .map_err(|_| Error::Unavailable)??;
    let meta = execute(
        &mut source,
        "/usr/bin/pdfinfo",
        &["-f", "1", "-l", "1", "/proc/self/fd/0"],
        cancel,
    )
    .await?;
    let (pages, _, _) = page_metadata(&meta, 1)?;
    let raw = execute(
        &mut source,
        "/usr/bin/pdftotext",
        &["-enc", "UTF-8", "-eol", "unix", "/proc/self/fd/0", "-"],
        cancel,
    )
    .await?;
    let text = std::str::from_utf8(&raw).map_err(|_| Error::InvalidPdf)?;
    let body = text.strip_suffix('\x0c').ok_or(Error::InvalidPdf)?;
    if body.contains('\0') || body.split('\x0c').count() != pages as usize {
        return Err(Error::InvalidPdf);
    }
    Ok(body.split('\x0c').map(|s| s.trim().to_owned()).collect())
}

/// Read the physical page count without copying or rendering a page.
pub(crate) async fn page_count(bytes: &[u8]) -> Result<u32, Error> {
    let _slot = super::ACTIVE_RENDERERS
        .acquire()
        .await
        .map_err(|_| Error::Unavailable)?;
    let mut source = snapshot(bytes)?;
    let meta = execute(
        &mut source,
        "/usr/bin/pdfinfo",
        &["-f", "1", "-l", "1", "/proc/self/fd/0"],
        &CancellationToken::new(),
    )
    .await?;
    page_metadata(&meta, 1).map(|(count, _, _)| count)
}

pub(super) async fn page(
    bytes: Vec<u8>,
    number: u32,
    cancel: &CancellationToken,
) -> Result<Rendered, Error> {
    if number == 0 || number > i32::MAX as u32 {
        return Err(Error::InvalidPage);
    }
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let mut source = tokio::task::spawn_blocking(move || snapshot(&bytes))
        .await
        .map_err(|_| Error::Unavailable)??;
    let number_arg = number.to_string();
    let metadata = execute(
        &mut source,
        "/usr/bin/pdfinfo",
        &["-f", &number_arg, "-l", &number_arg, "/proc/self/fd/0"],
        cancel,
    )
    .await;
    let metadata = match metadata {
        Err(Error::InvalidPdf) if number > 1 => {
            // pdfinfo itself rejects a page outside the selected range. Read
            // the first page to distinguish that from an unreadable document.
            let first = execute(
                &mut source,
                "/usr/bin/pdfinfo",
                &["-f", "1", "-l", "1", "/proc/self/fd/0"],
                cancel,
            )
            .await?;
            let (pages, _, _) = page_metadata(&first, 1)?;
            return Err(if number > pages {
                Error::PageOutsideDocument(pages)
            } else {
                Error::InvalidPdf
            });
        }
        result => result?,
    };
    let (pages, width, height) = page_metadata(&metadata, number)?;
    let dpi = PDF_DPI.to_string();
    let side;
    // Poppler needs an RGB raster with signed integer dimensions. Only
    // rescale if even the uncompressed pixels could not fit in memory.
    let scale = f64::from(PDF_DPI) / 72.0;
    let longest = (width.max(height) * scale).ceil();
    let area = (width * scale).ceil() * (height * scale).ceil();
    let pixels = (crate::core::allocation_capacity() / 3) as f64;
    let mut args = vec![
        "-f",
        &number_arg,
        "-l",
        &number_arg,
        "-png",
        "-singlefile",
        "-cropbox",
    ];
    if area > pixels || longest > f64::from(i32::MAX) {
        let fit = (longest * (pixels / area).sqrt()).min(f64::from(i32::MAX));
        side = (fit.floor().max(1.0) as u32).to_string();
        args.extend(["-scale-to", &side]);
    } else {
        args.extend(["-r", &dpi]);
    }
    // With no output prefix and -singlefile, pdftoppm writes the PNG to stdout.
    args.push("/proc/self/fd/0");
    let png = execute(
        &mut source,
        "/usr/bin/pdftoppm",
        &args,
        cancel,
    )
    .await?;
    if !png.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(Error::InvalidPdf);
    }
    let (width, height) = ImageReader::with_format(std::io::Cursor::new(&png), ImageFormat::Png)
        .into_dimensions()
        .map_err(|_| Error::InvalidPdf)?;
    if width == 0 || height == 0 {
        return Err(Error::InvalidPdf);
    }
    Ok(Rendered {
        png,
        pages,
        width,
        height,
    })
}

fn page_metadata(raw: &[u8], number: u32) -> Result<(u32, f64, f64), Error> {
    let text = std::str::from_utf8(raw).map_err(|_| Error::InvalidPdf)?;
    let mut counts = text.lines().filter_map(|line| line.strip_prefix("Pages:"));
    let pages = counts
        .next()
        .and_then(|field| field.trim().parse::<u32>().ok())
        .filter(|value| *value > 0)
        .ok_or(Error::InvalidPdf)?;
    if counts.next().is_some() {
        return Err(Error::InvalidPdf);
    }
    if number > pages {
        return Err(Error::PageOutsideDocument(pages));
    }
    let mut sizes = text.lines().filter_map(|line| {
        let (prefix, size) = line.split_once(':')?;
        let mut words = prefix.split_ascii_whitespace();
        if words.next()? != "Page" {
            return None;
        }
        match words.next()? {
            "size" if number == 1 => Some(size),
            n if n.parse::<u32>().ok() == Some(number) && words.next() == Some("size") => {
                Some(size)
            }
            _ => None,
        }
    });
    let mut words = sizes
        .next()
        .ok_or(Error::InvalidPdf)?
        .split_ascii_whitespace();
    let point = |value: Option<&str>| {
        value
            .and_then(|number| number.parse::<f64>().ok())
            .filter(|value| 0.0 < *value && value.is_finite())
            .ok_or(Error::InvalidPdf)
    };
    let width = point(words.next())?;
    if words.next() != Some("x") {
        return Err(Error::InvalidPdf);
    }
    let height = point(words.next())?;
    if words.next() != Some("pts") || sizes.next().is_some() {
        return Err(Error::InvalidPdf);
    }
    Ok((pages, width, height))
}

async fn execute(
    source: &mut File,
    executable: &str,
    arguments: &[&str],
    cancel: &CancellationToken,
) -> Result<Vec<u8>, Error> {
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    source
        .seek(SeekFrom::Start(0))
        .map_err(|_| Error::Unavailable)?;
    let input = source.try_clone().map_err(|_| Error::Unavailable)?;
    let mut command = crate::app::audio::codec_command(executable);
    command
        .args(arguments)
        .env("LC_ALL", "C")
        .current_dir("/")
        .stdin(Stdio::from(input))
        .stdout(Stdio::piped());
    let mut child = command.spawn().map_err(|_| Error::Unavailable)?;
    let mut stdout = child.stdout.take().ok_or(Error::Unavailable)?;
    let read = async {
        let mut bytes = Vec::new();
        stdout
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| Error::Unavailable)?;
        if !child
            .wait()
            .await
            .map_err(|_| Error::Unavailable)?
            .success()
        {
            return Err(Error::InvalidPdf);
        }
        Ok(bytes)
    };
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Error::Cancelled),
        result = read => result,
    };
    if result.is_err() && child.id().is_some() {
        // Explicit cancellation does not return until the child is reaped.
        // The kill-on-drop lease also covers caller cancellation/drop.
        let _ = child.kill().await;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn subprocess_preserves_output_and_reaps_on_cancellation() {
        let token = CancellationToken::new();
        let data = b"%PDF-1.4\nsynthetic input";
        let mut input = snapshot(data).unwrap();
        assert_eq!(
            execute(&mut input, "/usr/bin/cat", &[], &token)
                .await
                .unwrap(),
            data,
        );
        let cancel = async {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            token.cancel();
        };
        let child = execute(&mut input, "/usr/bin/sleep", &["20"], &token);
        // A cancelled reader must reap the child without waiting for a
        // natural exit. Only the test has a wall-clock deadline.
        let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(child, cancel)
        })
        .await
        .expect("cancellation did not reap the child");
        assert_eq!(result, Err(Error::Cancelled));
    }
}
