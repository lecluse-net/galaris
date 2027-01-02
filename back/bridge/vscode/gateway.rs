//! Translate authorized browser requests into code-server HTTP and WebSocket traffic.
mod http;
mod socket;
#[cfg(test)]
#[path = "tests/gateway/mod.rs"]
mod tests;

use super::editor::{EditorEndpoint, EditorStream};
use crate::core::http::ApiError;
use axum::{
    body::Body,
    extract::Request,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
};
use serde_json::json;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[cfg(test)]
pub(crate) use super::path::encode_path;
use super::path::unavailable;

fn disconnected() -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "Editor transport unavailable")
}


struct Upstream {
    id: Uuid,
    origin: String,
    path: String,
    host: String,
    headers: HeaderMap,
    bootstrap: bool,
    stream: EditorStream,
}

fn forwarding(origin: &str, credential: Option<&str>) -> Result<HeaderMap, ApiError> {
    let (scheme, host) = origin.split_once("://").ok_or_else(unavailable)?;
    let mut headers = HeaderMap::new();
    headers.insert("x-forwarded-host", host.parse().map_err(|_| unavailable())?);
    headers.insert("x-forwarded-proto", scheme.parse().map_err(|_| unavailable())?);
    if let Some(value) = credential {
        let mut auth = HeaderValue::from_str(&format!("Bearer {value}")).map_err(|_| disconnected())?;
        auth.set_sensitive(true);
        headers.insert(header::AUTHORIZATION, auth);
    }
    Ok(headers)
}

impl EditorEndpoint {
    pub(crate) async fn proxy(
        self,
        relative: String,
        origin: String,
        request: Request,
        shutdown: CancellationToken,
        revoked: impl Future<Output = ()> + Send + 'static,
    ) -> Result<Response, ApiError> {
        let id = self.id;
        let websocket = request.headers().contains_key(header::UPGRADE);
        let native = self.credential.is_none();
        let mut path = if native {
            format!("/{relative}")
        } else {
            format!("/sessions/{}/editor/{relative}", id)
        };
        if let Some(query) = request.uri().query() {
            path.push('?');
            path.push_str(query);
        }
        let headers = forwarding(&origin, self.credential.as_deref())?;
        let host = self.host.clone();
        let stream = tokio::select! {
            _ = shutdown.cancelled() => return Err(disconnected()),
            channel = self.connect() => channel.map_err(|_| disconnected())?,
        };
        let upstream = Upstream {
            id,
            origin,
            path,
            host,
            headers,
            bootstrap: native && relative.is_empty(),
            stream,
        };
        if websocket {
            socket::proxy(revoked, upstream, request).await
        } else {
            http::proxy(revoked, upstream, request).await
        }
    }
}
