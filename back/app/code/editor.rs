//! Browser leases for editor controls and the same-origin IDE gateway.

mod controls;
mod gateway;
pub(super) mod lifecycle;
mod opening;
mod reservations;
mod sessions;

use sessions::{Lease, Permit};

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use subtle::ConstantTimeEq;
use uuid::Uuid;

use crate::{
    app::console::{BoundConsole, ConsoleError, RepositoryTarget},
    core::{authorize, http::{ApiError, AppState}},
};

#[derive(Clone)]
struct Origin(Option<String>);

impl Origin {
    fn new(raw: &str, dev: bool) -> Self {
        let value = raw.trim().trim_end_matches('/');
        let valid = url::Url::parse(value).is_ok_and(|url| {
            (url.scheme() == "https" || (dev && url.scheme() == "http"))
                && url.origin().ascii_serialization() == value
        });
        Self(valid.then(|| value.to_owned()))
    }

    fn check(&self, headers: &HeaderMap) -> Result<&str, ApiError> {
        let origin = self.0.as_deref().ok_or_else(|| offline("code_editor_origin_invalid"))?;
        let host = origin.split_once("://").map(|(_, host)| host);
        if headers.get(header::HOST).and_then(|h| h.to_str().ok()) != host
            || headers.get_all(header::ORIGIN).iter().any(|value| value != origin)
        {
            return Err(ApiError::new(StatusCode::FORBIDDEN, "Use the application origin"));
        }
        Ok(origin)
    }
}

pub(crate) fn launch_routes(host: String, dev: bool) -> Router<AppState> {
    Router::new()
        .route("/api/code/gateway/{id}/launch", get(page).post(launch))
        .merge(controls::routes())
        .merge(gateway::routes())
        .merge(opening::routes())
        .layer(Extension(Origin::new(&host, dev)))
}

fn offline(reason: &'static str) -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, reason)
}

fn denied() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Invalid or expired editor launch")
}

fn credential() -> Result<String, ApiError> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| ApiError::internal())?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn digest(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

async fn page(
    Extension(origin): Extension<Origin>, Path(id): Path<Uuid>, headers: HeaderMap,
) -> Result<Response, ApiError> {
    let origin = origin.check(&headers)?;
    let nonce = credential()?;
    let html = format!(r#"<!doctype html><meta charset="utf-8"><script nonce="{nonce}">
const ticket = new URLSearchParams(location.hash.slice(1)).get('ticket');
history.replaceState(null, '', location.pathname);
fetch(location.pathname, {{method:'POST', headers:{{'Content-Type':'application/json'}}, body:JSON.stringify({{ticket}})}})
.then(response => {{ if (!response.ok) throw new Error(); return response.json() }})
.then(data => location.replace(data.url))
.catch(() => parent.postMessage({{type:'galaris.code.failed',session:'{id}'}},'{origin}'));
</script>"#);
    Ok(([
        (header::CACHE_CONTROL, "no-store".to_owned()),
        (header::REFERRER_POLICY, "no-referrer".to_owned()),
        (header::X_FRAME_OPTIONS, "SAMEORIGIN".to_owned()),
        (header::CONTENT_SECURITY_POLICY, format!("default-src 'none'; script-src 'nonce-{nonce}'; connect-src 'self'; frame-ancestors {origin}")),
    ], Html(html)).into_response())
}

#[derive(Deserialize)]
struct Ticket {
    ticket: String,
}

fn cookie_response(id: Uuid, cookie: &str, origin: &str, data: serde_json::Value) -> Response {
    let secure = if origin.starts_with("https://") { "; Secure" } else { "" };
    let value = format!("galaris_code={cookie}; Path=/api/code/gateway/{id}/; HttpOnly; SameSite=strict; Max-Age=86400{secure}");
    ([
        (header::SET_COOKIE, value.as_str()),
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
    ], Json(data)).into_response()
}

async fn launch(
    State(state): State<AppState>, Extension(origin): Extension<Origin>, Path(id): Path<Uuid>,
    headers: HeaderMap, Json(body): Json<Ticket>,
) -> Result<Response, ApiError> {
    let origin = origin.check(&headers)?;
    let mut tx = state.pool.begin().await?;
    let lease = Lease::lock(&mut tx, id, false).await?;
    let expected = lease.ticket_digest.as_deref().ok_or_else(denied)?;
    if body.ticket.is_empty() || !bool::from(expected.as_bytes().ct_eq(digest(&body.ticket).as_bytes())) {
        return Err(denied());
    }
    lease.target(&state, &mut tx).await?;
    let cookie = credential()?;
    sessions::launch(&mut tx, id, &cookie).await?;
    tx.commit().await?;
    Ok(cookie_response(id, &cookie, origin, json!({"url": format!("/api/code/gateway/{id}/editor/")})))
}

#[cfg(test)]
mod tests;
