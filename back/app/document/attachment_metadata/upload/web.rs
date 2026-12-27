//! Public HTTPS resources for document link cards and pasted images.
//! Each redirect gets a separate DNS-pinned connection without credentials.
use super::{ApiError, invalid};
use crate::core::outbound_https;
use reqwest::{Method, Response, header};
use url::Url;

fn bad_url() -> ApiError {
    invalid("Document resources require a public HTTPS URL")
}

fn unavailable() -> ApiError {
    ApiError::new(
        axum::http::StatusCode::BAD_GATEWAY,
        "Document resource unavailable",
    )
}

fn validate(url: &Url) -> Result<(), ApiError> {
    outbound_https::validate_url(url).map_err(|_| bad_url())?;
    if let Some(ip) = url
        .host_str()
        .and_then(|host| host.trim_matches(['[', ']']).parse().ok())
        && !outbound_https::public_ip(ip)
    {
        return Err(bad_url());
    }
    Ok(())
}

pub(in crate::app::document) fn link_url(raw: &str) -> Result<Url, ApiError> {
    if raw.contains('\\') || raw.chars().any(char::is_control) {
        return Err(bad_url());
    }
    let raw = raw.trim();
    let (scheme, rest) = raw.split_once("://").ok_or_else(bad_url)?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if !scheme.eq_ignore_ascii_case("https") || host.is_empty() || host.contains('@') {
        return Err(bad_url());
    }
    let url = Url::parse(raw).map_err(|_| bad_url())?;
    validate(&url)?;
    Ok(url)
}

pub(in crate::app::document) async fn fetch_web(
    url: &Url,
    limit: Option<u64>,
) -> Result<(Url, String, Vec<u8>), ApiError> {
    let request = async |url: Url| {
        outbound_https::send(
            Method::GET,
            url,
            header::HeaderMap::new(),
            None,
        )
        .await
        .map_err(|error| match error {
            outbound_https::Error::Refused => bad_url(),
            _ => unavailable(),
        })
    };
    read(url.clone(), limit, request).await
}

async fn read(
    mut url: Url,
    limit: Option<u64>,
    mut request: impl AsyncFnMut(Url) -> Result<Response, ApiError>,
) -> Result<(Url, String, Vec<u8>), ApiError> {
    let mut visited = std::collections::HashSet::new();
    while visited.insert(url.clone()) {
        validate(&url)?;
        let mut response = request(url.clone()).await?;
        if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            let next = response
                .headers()
                .get(header::LOCATION)
                .and_then(|h| h.to_str().ok())
                .filter(|s| !s.trim().is_empty() && !s.contains('\\'))
                .ok_or_else(unavailable)?;
            url = url.join(next).map_err(|_| bad_url())?;
            continue;
        }
        if !response.status().is_success() {
            return Err(unavailable());
        }
        let oversized = || invalid("HTTPS resource exceeds the configured file size.");
        if limit
            .zip(response.content_length())
            .is_some_and(|(limit, size)| size > limit)
        {
            return Err(oversized());
        }
        let media_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|h| h.to_str().ok())
            .unwrap_or("application/octet-stream")
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
            if limit.is_some_and(|n| (body.len() as u64).saturating_add(chunk.len() as u64) > n) {
                return Err(oversized());
            }
            body.try_reserve(chunk.len())
                .map_err(|_| ApiError::internal())?;
            body.extend_from_slice(&chunk);
        }
        return Ok((url, media_type, body));
    }
    Err(unavailable())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Response as Http;
    #[tokio::test]
    async fn document_web_reads_recheck_redirects_and_enforce_body_limits() {
        let url = link_url("https://images.example.invalid/gallery").unwrap();
        let mut calls = 0;
        let redirected = read(url.clone(), None, async |_: Url| {
            calls += 1;
            Ok(Http::builder()
                .status(302)
                .header("Location", "https://127.0.0.1/image")
                .body(Vec::<u8>::new())
                .unwrap()
                .into())
        })
        .await;
        assert!(redirected.is_err());
        assert_eq!(calls, 1);
        async fn response(url: Url) -> Result<Response, ApiError> {
            let mut http = Http::builder();
            if url.path() == "/gallery" {
                http = http.status(302).header("Location", "/image");
            }
            Ok(http
                .header("Content-Type", "IMAGE/PNG; charset=utf-8")
                .body(vec![1u8, 2, 3, 4])
                .unwrap()
                .into())
        }
        assert!(read(url.clone(), Some(3), response).await.is_err());
        let (target, mime, body) = read(url.clone(), None, response).await.unwrap();
        assert_eq!(target.path(), "/image");
        assert_eq!(mime, "image/png");
        assert_eq!(body, vec![1, 2, 3, 4]);
        let mut hops = 0;
        let result = read(url, None, async |_: Url| {
            hops += 1;
            Ok(Http::builder()
                .status(302)
                .header("Location", format!("/step/{}", hops.min(8)))
                .body(Vec::<u8>::new())
                .unwrap()
                .into())
        })
        .await;
        assert!(result.is_err());
        assert_eq!(hops, 9);
    }
}
