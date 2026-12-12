//! Render a single physical PDF page in a bounded child without named files.

use std::{
    fs::File,
    io::{Seek, SeekFrom},
    process::Stdio,
    time::Duration,
};

use image::{ImageFormat, ImageReader};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    time::{Instant, timeout_at},
};
use tokio_util::sync::CancellationToken;

use super::{Error, MAX_PDF, MAX_PNG};

const MAX_SIDE: u32 = 3000;
const METADATA_LIMIT: usize = 256_000;
const PDF_DPI: u32 = 144;
const WALL_TIME: Duration = Duration::from_secs(60);

pub(super) struct Rendered {
    pub png: Vec<u8>,
    pub pages: u32,
    pub width: u32,
    pub height: u32,
}

/// A sealed anonymous descriptor gives Poppler a seekable snapshot without
/// letting it reopen the original file or making caller paths CLI arguments.
fn snapshot(bytes: &[u8]) -> Result<File, Error> {
    if bytes.len() > MAX_PDF as usize || !bytes.starts_with(b"%PDF-") {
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
    let deadline = Instant::now() + WALL_TIME;
    let mut source = tokio::task::spawn_blocking(move || snapshot(&bytes))
        .await
        .map_err(|_| Error::Unavailable)??;
    let meta = execute(
        &mut source,
        "/usr/bin/pdfinfo",
        &["-f", "1", "-l", "1", "/proc/self/fd/0"],
        METADATA_LIMIT,
        deadline,
        cancel,
    )
    .await?;
    let (pages, _) = page_metadata(&meta, 1)?;
    if pages > 4096 {
        return Err(Error::OutputTooLarge);
    }
    let raw = execute(
        &mut source,
        "/usr/bin/pdftotext",
        &["-enc", "UTF-8", "-eol", "unix", "/proc/self/fd/0", "-"],
        8_000_000,
        deadline,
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
    let deadline = Instant::now() + WALL_TIME;
    let mut source = tokio::task::spawn_blocking(move || snapshot(&bytes))
        .await
        .map_err(|_| Error::Unavailable)??;
    let number_arg = number.to_string();
    let metadata = execute(
        &mut source,
        "/usr/bin/pdfinfo",
        &["-f", &number_arg, "-l", &number_arg, "/proc/self/fd/0"],
        METADATA_LIMIT,
        deadline,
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
                METADATA_LIMIT,
                deadline,
                cancel,
            )
            .await?;
            let (pages, _) = page_metadata(&first, 1)?;
            return Err(if number > pages {
                Error::PageOutsideDocument(pages)
            } else {
                Error::InvalidPdf
            });
        }
        result => result?,
    };
    let (pages, longest_points) = page_metadata(&metadata, number)?;
    let dpi = PDF_DPI.to_string();
    let side = MAX_SIDE.to_string();
    let mut args = vec![
        "-f",
        &number_arg,
        "-l",
        &number_arg,
        "-png",
        "-singlefile",
        "-cropbox",
    ];
    if longest_points * (f64::from(PDF_DPI) / 72.0) > f64::from(MAX_SIDE) {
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
        MAX_PNG,
        deadline,
        cancel,
    )
    .await?;
    if !png.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(Error::InvalidPdf);
    }
    let (width, height) = ImageReader::with_format(std::io::Cursor::new(&png), ImageFormat::Png)
        .into_dimensions()
        .map_err(|_| Error::InvalidPdf)?;
    if !(1..=MAX_SIDE).contains(&width) || !(1..=MAX_SIDE).contains(&height) {
        return Err(Error::InvalidPdf);
    }
    Ok(Rendered {
        png,
        pages,
        width,
        height,
    })
}

fn page_metadata(raw: &[u8], number: u32) -> Result<(u32, f64), Error> {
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
            .filter(|value| 0.0 < *value && *value <= 1_000_000.0)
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
    Ok((pages, width.max(height)))
}

async fn execute(
    source: &mut File,
    executable: &str,
    arguments: &[&str],
    maximum: usize,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, Error> {
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    if Instant::now() >= deadline {
        return Err(Error::Timeout);
    }
    source
        .seek(SeekFrom::Start(0))
        .map_err(|_| Error::Unavailable)?;
    let input = source.try_clone().map_err(|_| Error::Unavailable)?;
    let mut command = Command::new(executable);
    command
        .args(arguments)
        .env_clear()
        .env("LC_ALL", "C")
        .current_dir("/")
        .stdin(Stdio::from(input))
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    // SAFETY: before exec the hook only invokes setrlimit/errno. Resource limits
    // constrain malformed and very large PDFs without burdening the server.
    unsafe {
        command.pre_exec(|| {
            for (resource, maximum) in [
                (libc::RLIMIT_AS, 2 * 1024 * 1024 * 1024),
                (libc::RLIMIT_CPU, 30),
                (libc::RLIMIT_FSIZE, MAX_PNG as libc::rlim_t),
            ] {
                let limit = libc::rlimit {
                    rlim_cur: maximum,
                    rlim_max: maximum,
                };
                if libc::setrlimit(resource, &limit) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let mut child = command.spawn().map_err(|_| Error::Unavailable)?;
    let stdout = child.stdout.take().ok_or(Error::Unavailable)?;
    let read = async {
        let mut bytes = Vec::new();
        stdout
            .take(maximum as u64 + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| Error::Unavailable)?;
        if bytes.len() > maximum {
            return Err(Error::OutputTooLarge);
        }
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
        result = timeout_at(deadline, read) => result.unwrap_or(Err(Error::Timeout)),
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
    async fn subprocess_output_and_duration_are_bounded() {
        let token = CancellationToken::new();
        let mut input = snapshot(b"%PDF-1.4\nbounded synthetic input").unwrap();
        assert_eq!(
            execute(
                &mut input,
                "/usr/bin/head",
                &["-c", "6"],
                5,
                Instant::now() + Duration::from_secs(2),
                &token,
            )
            .await,
            Err(Error::OutputTooLarge),
        );
        let start = Instant::now();
        assert_eq!(
            execute(
                &mut input,
                "/usr/bin/sleep",
                &["20"],
                64,
                start + Duration::from_millis(100),
                &token,
            )
            .await,
            Err(Error::Timeout),
        );
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
