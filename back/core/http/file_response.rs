//! Stream an already authorized file with conservative HTTP representation headers.

use std::{fmt::Write as _, io, ops::Range};

use axum::{
    body::{Body, Bytes},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use super::ApiError;

pub(crate) enum Disposition {
    Inline,
    Attachment,
}

pub(crate) struct Representation<'a> {
    pub(crate) name: &'a str,
    pub(crate) media_type: &'a str,
    pub(crate) size: u64,
    pub(crate) sha256: &'a str,
    pub(crate) disposition: Disposition,
    pub(crate) content_security_policy: Option<&'static str>,
}

pub(crate) async fn serve(
    mut file: tokio::fs::File,
    input: Representation<'_>,
    request: &HeaderMap,
) -> Result<Response, ApiError> {
    let entity_tag = entity_tag(input.sha256);
    let range = match download_range(request, input.size, entity_tag.as_ref()) {
        Ok(range) => range,
        Err(RangeError::Malformed) => {
            return Err(ApiError::new(StatusCode::BAD_REQUEST, "Invalid byte range"));
        }
        Err(RangeError::Unsatisfied) => {
            let mut response = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
            response.headers_mut().insert(
                header::CONTENT_RANGE,
                header_value(&format!("bytes */{}", input.size))?,
            );
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, no-store"),
            );
            return Ok(response);
        }
    };
    let (status, length) = if let Some(range) = &range {
        file.seek(io::SeekFrom::Start(range.start))
            .await
            .map_err(|_| ApiError::internal())?;
        (StatusCode::PARTIAL_CONTENT, range.end - range.start)
    } else {
        (StatusCode::OK, input.size)
    };
    let mut response = (status, Body::from_stream(content_chunks(file, length))).into_response();
    let response_headers = response.headers_mut();
    let source = source_code(input.name, input.media_type);
    let media_type = if source {
        HeaderValue::from_static("text/plain; charset=utf-8")
    } else {
        HeaderValue::from_str(input.media_type)
            .unwrap_or(HeaderValue::from_static("application/octet-stream"))
    };
    response_headers.insert(header::CONTENT_TYPE, media_type);
    response_headers.insert(header::CONTENT_LENGTH, header_value(&length.to_string())?);
    response_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response_headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response_headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    response_headers.insert(
        header::CONTENT_DISPOSITION,
        header_value(&disposition(input.name, input.disposition, source))?,
    );
    let policy = if source {
        Some("sandbox; default-src 'none'")
    } else {
        input.content_security_policy
    };
    if let Some(policy) = policy {
        response_headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(policy),
        );
    }
    if let Some(value) = entity_tag {
        response_headers.insert(header::ETAG, value);
    }
    if let Some(range) = range {
        response_headers.insert(
            header::CONTENT_RANGE,
            header_value(&format!(
                "bytes {}-{}/{}",
                range.start,
                range.end - 1,
                input.size
            ))?,
        );
    }
    Ok(response)
}

fn content_chunks(
    mut file: tokio::fs::File,
    mut remaining: u64,
) -> impl futures_util::Stream<Item = io::Result<Bytes>> {
    async_stream::try_stream! {
        while remaining != 0 {
            let mut chunk = vec![0u8; remaining.min(64 * 1024) as usize];
            let read = file.read(&mut chunk).await?;
            if read == 0 {
                Err(io::Error::from(io::ErrorKind::UnexpectedEof))?;
            }
            chunk.truncate(read);
            remaining -= read as u64;
            yield Bytes::from(chunk);
        }
    }
}

fn header_value(value: &str) -> Result<HeaderValue, ApiError> {
    HeaderValue::from_str(value).map_err(|_| ApiError::internal())
}

const SOURCE_EXTENSIONS: &[&str] = &[
    "js", "mjs", "cjs", "jsx", "ts", "mts", "cts", "tsx", "py", "pyi", "pyw", "sh", "bash", "zsh",
    "fish", "csh", "ps1", "psm1", "bat", "cmd", "rb", "php", "pl", "pm", "c", "h", "cpp", "cc",
    "cxx", "hpp", "cs", "java", "kt", "kts", "go", "rs", "swift", "lua", "r", "dart", "vue",
    "svelte", "css", "scss", "less", "sql", "json", "jsonl", "ipynb", "yaml", "yml", "xml", "xsd",
    "xsl", "ini", "toml", "conf", "diff", "patch", "env",
];
const SOURCE_MEDIA: &[&str] = &[
    "application/javascript",
    "text/javascript",
    "application/ecmascript",
    "text/ecmascript",
    "application/x-javascript",
    "application/typescript",
    "text/typescript",
    "application/x-sh",
    "application/x-shellscript",
    "text/x-shellscript",
    "application/x-csh",
    "text/x-python",
    "application/x-python",
    "application/x-httpd-php",
    "text/x-php",
    "text/css",
    "text/x-c",
    "text/x-c++",
    "text/x-java-source",
];

pub(crate) fn source_code(name: &str, media_type: &str) -> bool {
    let name = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        name.as_str(),
        "dockerfile" | "makefile" | "gnumakefile" | ".env"
    ) || name.starts_with("dockerfile.")
        || name.starts_with(".env.")
        || name.rsplit_once('.').is_some_and(|(stem, extension)| {
            !stem.is_empty() && SOURCE_EXTENSIONS.contains(&extension)
        })
        || SOURCE_MEDIA.contains(
            &media_type
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
                .as_str(),
        )
}

fn disposition(name: &str, kind: Disposition, source: bool) -> String {
    let directive = if !source && matches!(kind, Disposition::Inline) {
        "inline"
    } else {
        "attachment"
    };
    let simple = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte);
    if !source && name.bytes().all(simple) {
        return format!("{directive}; filename=\"{name}\"");
    }
    let mut value = format!("{directive}; filename*=utf-8''");
    for byte in name.bytes() {
        if simple(byte) {
            value.push(char::from(byte));
        } else {
            let _ = write!(value, "%{byte:02X}");
        }
    }
    value
}

fn entity_tag(sha256: &str) -> Option<HeaderValue> {
    if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    HeaderValue::from_str(&format!("\"{sha256}\"")).ok()
}

#[derive(Debug, PartialEq, Eq)]
enum RangeError {
    Malformed,
    Unsatisfied,
}

fn download_range(
    request: &HeaderMap,
    size: u64,
    entity_tag: Option<&HeaderValue>,
) -> Result<Option<Range<u64>>, RangeError> {
    if request
        .get(header::IF_RANGE)
        .is_some_and(|value| Some(value) != entity_tag)
    {
        return Ok(None);
    }
    let Some(value) = request.get(header::RANGE) else {
        return Ok(None);
    };
    let value = value.to_str().map_err(|_| RangeError::Malformed)?;
    let value = value
        .strip_prefix("bytes=")
        .ok_or(RangeError::Malformed)?
        .trim();
    // This download surface supports single-range responses. HTTP permits
    // returning the complete representation if the server ignores a range set.
    if value.contains(',') {
        return Ok(None);
    }
    let (start, end) = value.split_once('-').ok_or(RangeError::Malformed)?;
    let parse = |value: &str| {
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(RangeError::Malformed);
        }
        value.parse::<u64>().map_err(|_| RangeError::Malformed)
    };
    if start.is_empty() {
        let suffix = parse(end)?;
        return if suffix == 0 || size == 0 {
            Err(RangeError::Unsatisfied)
        } else {
            Ok(Some(size.saturating_sub(suffix)..size))
        };
    }
    let start = parse(start)?;
    let end = if end.is_empty() {
        size
    } else {
        let inclusive = parse(end)?;
        if inclusive < start {
            return Err(RangeError::Malformed);
        }
        inclusive.saturating_add(1).min(size)
    };
    if start >= size {
        return Err(RangeError::Unsatisfied);
    }
    Ok(Some(start..end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_ranges_are_bounded_by_the_selected_representation() {
        let mut request = HeaderMap::new();
        for (header, expected) in [
            ("bytes=4-5", Ok(Some(4..6))),
            ("bytes=4-99", Ok(Some(4..8))),
            ("bytes=4-", Ok(Some(4..8))),
            ("bytes=-3", Ok(Some(5..8))),
            ("bytes=8-", Err(RangeError::Unsatisfied)),
            ("bytes=+1-3", Err(RangeError::Malformed)),
            ("bytes=5-3", Err(RangeError::Malformed)),
        ] {
            request.insert(header::RANGE, HeaderValue::from_static(header));
            assert_eq!(download_range(&request, 8, None), expected);
        }
        request.insert(header::RANGE, HeaderValue::from_static("bytes=4-7"));
        let validator = HeaderValue::from_static("\"snapshot\"");
        request.insert(header::IF_RANGE, validator.clone());
        assert_eq!(
            download_range(&request, 8, Some(&validator)),
            Ok(Some(4..8))
        );
        assert_eq!(download_range(&request, 8, None), Ok(None));
    }
}
