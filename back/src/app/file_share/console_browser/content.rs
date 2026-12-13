//! Bounded streaming of pinned Console files without a local materialization.

use std::{
    io::{self, Write},
    time::{Duration, Instant},
};

use axum::{
    body::{Body, Bytes},
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use tokio::sync::mpsc::{self, Sender, error::TrySendError};

use crate::{
    app::console::{ConsoleFiles, FileEntry},
    core::http::ApiError,
};

use super::{invalid, uri};

const MAX_BYTES: u64 = 512 * 1024 * 1024;
type Chunk = Result<Bytes, io::Error>;

pub(super) fn response(
    files: ConsoleFiles,
    entry: FileEntry,
    preview: bool,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    if entry.is_dir {
        return Err(invalid(headers));
    }
    if entry.size > MAX_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Resource exceeds the size limit",
        ));
    }
    let ranges: Vec<_> = headers.get_all(header::RANGE).iter().collect();
    let (first, length, partial) = match ranges.as_slice() {
        [] => (0, entry.size, false),
        [range] => match range
            .to_str()
            .ok()
            .and_then(|value| parse_range(value, entry.size))
        {
            Some((first, length)) => (first, length, true),
            None => return unsatisfiable(entry.size),
        },
        _ => return unsatisfiable(entry.size),
    };
    let name = entry.path.rsplit('/').next().unwrap_or("file");
    let (media, disposition) = presentation(entry.mime_type, preview);
    let response = Response::builder()
        .status(if partial {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        })
        .header(header::CONTENT_TYPE, media)
        .header(header::CONTENT_LENGTH, length)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(
            header::CONTENT_DISPOSITION,
            format!("{disposition}; filename*=UTF-8''{}", uri::encode(name, b"")),
        )
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'",
        )
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    let response = if partial {
        response.header(
            header::CONTENT_RANGE,
            format!("bytes {first}-{}/{}", first + length - 1, entry.size),
        )
    } else {
        response
    };
    response
        .body(stream(files, entry.path, first, length))
        .map_err(|_| ApiError::internal())
}

pub(super) fn stream(files: ConsoleFiles, path: String, first: u64, length: u64) -> Body {
    let (sender, receiver) = mpsc::channel(4);
    let body = Body::from_stream(futures_util::stream::unfold(
        receiver,
        |mut receiver| async { receiver.recv().await.map(|chunk| (chunk, receiver)) },
    ));
    if length != 0 {
        tokio::spawn(async move {
            let writer = StreamWriter {
                sender: sender.clone(),
                deadline: Instant::now() + Duration::from_secs(60),
            };
            if files
                .download_to(path, writer, first, Some(length), length, true)
                .await
                .is_err()
            {
                let _ = sender
                    .send(Err(io::Error::other("Console stream did not complete")))
                    .await;
            }
        });
    }
    body
}

pub(in crate::app::file_share) fn unsatisfiable(size: u64) -> Result<Response, ApiError> {
    Response::builder()
        .status(StatusCode::RANGE_NOT_SATISFIABLE)
        .header(header::CONTENT_RANGE, format!("bytes */{size}"))
        .header(header::CACHE_CONTROL, "private, no-store")
        .body(Body::empty())
        .map_err(|_| ApiError::internal())
}

pub(in crate::app::file_share) fn presentation(media: &str, preview: bool) -> (&str, &'static str) {
    if !preview {
        return (media, "attachment");
    }
    match media {
        "text/html" | "image/svg+xml" | "text/markdown" => ("text/plain; charset=utf-8", "inline"),
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "text/plain"
        | "application/pdf" | "application/json" | "video/mp4" | "audio/mpeg" => (media, "inline"),
        _ => ("application/octet-stream", "attachment"),
    }
}

pub(in crate::app::file_share) fn parse_range(value: &str, size: u64) -> Option<(u64, u64)> {
    let (first, last) = value.strip_prefix("bytes=")?.split_once('-')?;
    if size == 0 {
        return None;
    }
    let number = |part: &str| {
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            None
        } else {
            part.parse::<u64>().ok()
        }
    };
    if first.is_empty() {
        let length = number(last)?.min(size);
        return (length > 0).then_some((size - length, length));
    }
    let first = number(first)?;
    if first >= size {
        return None;
    }
    let last = if last.is_empty() {
        size - 1
    } else {
        number(last)?.min(size - 1)
    };
    (last >= first).then(|| (first, last - first + 1))
}

struct StreamWriter {
    sender: Sender<Chunk>,
    deadline: Instant,
}

impl Write for StreamWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let mut chunk = Ok(Bytes::copy_from_slice(data));
        loop {
            match self.sender.try_send(chunk) {
                Ok(()) => return Ok(data.len()),
                Err(TrySendError::Closed(_)) => return Err(io::ErrorKind::BrokenPipe.into()),
                Err(TrySendError::Full(_)) if Instant::now() >= self.deadline => {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                Err(TrySendError::Full(remaining)) => {
                    chunk = remaining;
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ranges_clamp_and_never_serve_a_missing_offset() {
        assert_eq!(parse_range("bytes=2-5", 8), Some((2, 4)));
        assert_eq!(parse_range("bytes=5-500", 8), Some((5, 3)));
        assert_eq!(parse_range("bytes=-3", 8), Some((5, 3)));
        assert_eq!(parse_range("bytes=4-", 8), Some((4, 4)));
        for invalid in [
            "bytes=8-",
            "bytes=-0",
            "bytes=3-2",
            "bytes=0-1,4-5",
            "bytes=+1-3",
        ] {
            assert!(parse_range(invalid, 8).is_none());
        }
    }
    #[test]
    fn active_documents_are_never_rendered_inline_as_html_or_svg() {
        assert_eq!(
            presentation("text/html", true),
            ("text/plain; charset=utf-8", "inline")
        );
        assert_eq!(
            presentation("image/svg+xml", true),
            ("text/plain; charset=utf-8", "inline")
        );
        assert_eq!(
            presentation("text/html", false),
            ("text/html", "attachment")
        );
    }
}
