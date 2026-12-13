//! Public HTTPS resources have no provider credentials and never enter the index.

use std::{io, time::Duration};

use axum::{
    Json,
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::Response,
};
use reqwest::Response as Remote;
use serde_json::{Value, json};
use tokio::{
    fs::File,
    io::{AsyncSeekExt, AsyncWriteExt},
};
use unicode_normalization::UnicodeNormalization;
use url::Url;

use super::{super::access, content, invalid, uri};
use crate::core::{
    http::{
        ApiError, AppState,
        file_response::{self, Disposition, Representation},
    },
    outbound_https::{self, Error},
    user::Actor,
};

const MAX_BYTES: u64 = 512 * 1024 * 1024;
const CONNECT: Duration = Duration::from_secs(10);
const READ_TIMEOUT: Duration = Duration::from_secs(60);
const TIMEOUT: Duration = Duration::from_secs(120);

fn upstream() -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, "Resource provider unavailable")
}

fn too_large() -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "Resource exceeds the size limit",
    )
}

fn bad_uri() -> ApiError {
    invalid(&HeaderMap::new())
}

async fn bounded<T>(work: impl Future<Output = Result<T, ApiError>>) -> Result<T, ApiError> {
    tokio::time::timeout(TIMEOUT, work)
        .await
        .map_err(|_| timed_out())?
}

fn timed_out() -> ApiError {
    ApiError::new(StatusCode::GATEWAY_TIMEOUT, "Resource provider timed out")
}

async fn authorize(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    authorize_metadata(state, actor, agent, headers, super::MetadataAccess::Browser).await
}

async fn authorize_metadata(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    headers: &HeaderMap,
    rights: super::MetadataAccess,
) -> Result<(), ApiError> {
    // Release role and agent locks before DNS or provider I/O.
    access::for_agent(state, actor, headers, agent, rights.grants())
        .await?
        .commit()
        .await?;
    Ok(())
}

fn decoded(input: &str) -> Result<String, ApiError> {
    let mut bytes = input.as_bytes();
    let mut value = Vec::with_capacity(bytes.len());
    while let Some((&byte, rest)) = bytes.split_first() {
        if byte == b'%' && rest.len() >= 2 && rest[..2].iter().all(u8::is_ascii_hexdigit) {
            let digits = std::str::from_utf8(&rest[..2]).map_err(|_| bad_uri())?;
            value.push(u8::from_str_radix(digits, 16).map_err(|_| bad_uri())?);
            bytes = &rest[2..];
        } else {
            value.push(byte);
            bytes = rest;
        }
    }
    let text = String::from_utf8_lossy(&value);
    if text.chars().any(char::is_control) {
        return Err(bad_uri());
    }
    Ok(text.nfc().collect())
}

struct Resource {
    url: Url,
    entry: String,
}

impl Resource {
    fn parse(value: &str, base: Option<&Url>) -> Result<Self, ApiError> {
        if value.is_empty()
            || value.len() > 8192
            || value.contains('\\')
            || value.chars().any(char::is_control)
        {
            return Err(bad_uri());
        }
        // Reject even empty userinfo, which URL parsing otherwise discards.
        let reference = value.trim();
        if reference.is_empty() {
            return Err(bad_uri());
        }
        let authority = reference.strip_prefix("//").or_else(|| {
            let (scheme, tail) = reference.split_once("://")?;
            scheme.eq_ignore_ascii_case("https").then_some(tail)
        });
        if let Some(authority) = authority {
            let host = authority.split(['/', '?', '#']).next().unwrap_or_default();
            if host.is_empty() || host.contains('@') {
                return Err(bad_uri());
            }
        } else if base.is_none() {
            return Err(bad_uri());
        }
        let mut url = Url::options()
            .base_url(base)
            .parse(reference)
            .map_err(|_| bad_uri())?;
        outbound_https::validate_url(&url).map_err(|_| bad_uri())?;
        let path = decoded(url.path())?;
        url.set_path(&uri::encode(&path, b"/!$&'()*+,;=@:"));
        if let Some(query) = url.query() {
            decoded(query)?;
        }
        outbound_https::validate_url(&url).map_err(|_| bad_uri())?;
        let entry = path
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_owned();
        Ok(Self { url, entry })
    }

    fn name(&self) -> &str {
        if matches!(self.entry.as_str(), "" | "." | "..") {
            "resource"
        } else {
            &self.entry
        }
    }

    fn descriptor(&self, headers: &HeaderMap) -> Value {
        let modified = field(headers, header::LAST_MODIFIED).filter(|v| !v.is_empty());
        json!({
            "uri":self.url.as_str(),"name":self.name(),
            "entry_name":if self.entry.is_empty(){"https"}else{self.entry.as_str()},
            "is_collection":false,"media_type":media_type(headers),"size":size(headers),
            "modified_at":modified,"capabilities":["copy","info","read"],
            "revision":null,"lock_version":null,"checksum":null,"etag":null,
            "metadata":{},"indexing_status":"excluded","label_code":null
        })
    }

    async fn request(&self, method: Method, range: Option<(u64, u64)>) -> Result<Remote, ApiError> {
        let mut url = self.url.clone();
        let mut headers = HeaderMap::new();
        headers.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("identity"),
        );
        if let Some((start, end)) = range {
            headers.insert(
                header::RANGE,
                HeaderValue::from_str(&format!("bytes={start}-{end}")).map_err(|_| bad_uri())?,
            );
        }
        for hop in 0..=5 {
            // The core pins the complete validated DNS result, disables proxies
            // and automatic redirects, and preserves origin SNI and Host.
            let send = outbound_https::send(
                method.clone(),
                url.clone(),
                headers.clone(),
                None,
                CONNECT,
                TIMEOUT,
            );
            let reply = tokio::time::timeout(READ_TIMEOUT, send)
                .await
                .map_err(|_| timed_out())?
                .map_err(|e| match e {
                    Error::Refused => bad_uri(),
                    Error::Unavailable => upstream(),
                })?;
            match reply.status().as_u16() {
                301 | 302 | 303 | 307 | 308 if hop < 5 => {
                    let location = field(reply.headers(), header::LOCATION).ok_or_else(upstream)?;
                    url = Self::parse(location, Some(&url))?.url;
                }
                200..=299 => {
                    if reply
                        .headers()
                        .get_all(header::CONTENT_ENCODING)
                        .iter()
                        .any(|v| !v.as_bytes().eq_ignore_ascii_case(b"identity"))
                    {
                        return Err(upstream());
                    }
                    return Ok(reply);
                }
                _ => return Err(upstream()),
            }
        }
        Err(upstream())
    }
}

fn field(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    headers.get(name)?.to_str().ok().map(str::trim)
}

fn media_type(headers: &HeaderMap) -> &str {
    field(headers, header::CONTENT_TYPE)
        .and_then(|v| v.split(';').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("application/octet-stream")
}

fn size(headers: &HeaderMap) -> Option<u64> {
    field(headers, header::CONTENT_LENGTH)?.parse().ok()
}

pub(super) async fn info(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    _management: bool,
    rights: super::MetadataAccess,
) -> Result<Json<Value>, ApiError> {
    let headers = HeaderMap::new();
    authorize_metadata(state, actor, agent, &headers, rights).await?;
    let resource = Resource::parse(uri, None)?;
    let reply = bounded(resource.request(Method::HEAD, None)).await?;
    authorize_metadata(state, actor, agent, &headers, rights).await?;
    Ok(Json(resource.descriptor(reply.headers())))
}

// A URL denotes a single file. Never crawl the parent origin.
pub(super) async fn entries(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    _uri: &str,
    _management: bool,
    _limit: usize,
    _cursor: Option<&str>,
) -> Result<Json<Value>, ApiError> {
    authorize(state, actor, agent, &HeaderMap::new()).await?;
    Err(bad_uri())
}

pub(super) async fn search(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    _uri: &str,
    _management: bool,
    _query: &str,
    _cursor: Option<&str>,
) -> Result<Json<Value>, ApiError> {
    authorize(state, actor, agent, &HeaderMap::new()).await?;
    Err(bad_uri())
}

async fn temporary() -> io::Result<File> {
    let file = tokio::task::spawn_blocking(|| -> io::Result<std::fs::File> {
        let dir = std::env::temp_dir();
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
            #[cfg(target_os = "linux")]
            if let Ok(file) = options.clone().custom_flags(libc::O_TMPFILE).open(&dir) {
                return Ok(file);
            }
        }
        // On filesystems without O_TMPFILE, unlink before writing any data.
        let path = dir.join(format!("galaris-browser-{}", uuid::Uuid::new_v4()));
        let file = options.create_new(true).open(&path)?;
        std::fs::remove_file(path)?;
        Ok(file)
    })
    .await??;
    Ok(File::from_std(file))
}

async fn snapshot(mut reply: Remote, limit: u64) -> Result<(File, u64, String), ApiError> {
    if reply.status() != StatusCode::OK {
        return Err(upstream());
    }
    let declared = size(reply.headers());
    if declared.is_some_and(|n| n > limit) {
        return Err(too_large());
    }
    let media = media_type(reply.headers()).to_ascii_lowercase();
    let mut file = temporary().await.map_err(|_| ApiError::internal())?;
    let mut total = 0;
    while let Some(chunk) = tokio::time::timeout(READ_TIMEOUT, reply.chunk())
        .await
        .map_err(|_| timed_out())?
        .map_err(|_| upstream())?
    {
        total += chunk.len() as u64;
        if total > limit {
            return Err(too_large());
        }
        file.write_all(&chunk)
            .await
            .map_err(|_| ApiError::internal())?;
    }
    if declared.is_some_and(|n| n != total) {
        return Err(upstream());
    }
    file.flush().await.map_err(|_| ApiError::internal())?;
    file.rewind().await.map_err(|_| ApiError::internal())?;
    Ok((file, total, media))
}

pub(super) async fn content(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    _management: bool,
    preview: bool,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    authorize(state, actor, agent, headers).await?;
    let resource = Resource::parse(uri, None)?;
    let (file, total, media) = bounded(async {
        resource.request(Method::HEAD, None).await?;
        let snapshot = snapshot(resource.request(Method::GET, None).await?, MAX_BYTES).await?;
        resource.request(Method::HEAD, None).await?;
        Ok(snapshot)
    })
    .await?;
    authorize(state, actor, agent, headers).await?;
    let (media_type, disposition) = content::presentation(&media, preview);
    file_response::serve(
        file,
        Representation {
            name: resource.name(),
            media_type,
            size: total,
            sha256: "",
            disposition: if disposition == "inline" {
                Disposition::Inline
            } else {
                Disposition::Attachment
            },
            content_security_policy: Some("sandbox; default-src 'none'"),
        },
        headers,
    )
    .await
}

#[cfg(target_os = "linux")]
mod video;
#[cfg(target_os = "linux")]
pub(super) use video::playback;

#[cfg(test)]
mod tests;

/// Only called for a validated YouTube video ID on a visible Chat message.
/// The image endpoint has no browser session or inherited provider credentials.
pub(crate) async fn youtube_thumbnail(video: &str) -> Option<(String, Vec<u8>)> {
    if video.len() != 11
        || !video
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return None;
    }
    let url = format!("https://i.ytimg.com/vi/{video}/hqdefault.jpg");
    let resource = Resource::parse(&url, None).ok()?;
    tokio::time::timeout(Duration::from_secs(15), async {
        const LIMIT: usize = 5 * 1024 * 1024;
        let mut reply = resource.request(Method::GET, None).await.ok()?;
        let media = media_type(reply.headers()).to_ascii_lowercase();
        if !matches!(
            media.as_str(),
            "image/gif" | "image/avif" | "image/jpeg" | "image/png" | "image/webp"
        ) || size(reply.headers()).is_some_and(|bytes| bytes > LIMIT as u64)
        {
            return None;
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = reply.chunk().await.ok()? {
            if chunk.len() > LIMIT - bytes.len() {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        (!bytes.is_empty()).then_some((media, bytes))
    })
    .await
    .ok()
    .flatten()
}
