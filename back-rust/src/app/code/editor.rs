//! Browser leases for editor controls and the same-origin IDE gateway.

mod controls;
mod gateway;
pub(super) mod lifecycle;
mod opening;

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
    app::console::{BoundConsole, CheckoutObservation, ConsoleError, RepositoryTarget},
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

#[derive(sqlx::FromRow)]
struct Lease {
    user_id: i32,
    role_id: Option<i32>,
    session_family: String,
    ticket_digest: Option<String>,
    cookie_digest: Option<String>,
    mode: String,
    workspace_id: Uuid,
    connection_id: i32,
    agent_id: i32,
    root: String,
    home: String,
    git_paths: sqlx::types::Json<Vec<String>>,
    generation: String,
    connection_fingerprint: String,
}

async fn live(
    tx: &mut Transaction<'_, Postgres>, id: Uuid, resuming: bool,
) -> Result<Lease, ApiError> {
    lease(tx, id, resuming, false).await
}

async fn lease(
    tx: &mut Transaction<'_, Postgres>, id: Uuid, resuming: bool, include_opening: bool,
) -> Result<Lease, ApiError> {
    let row = sqlx::query_as::<_, Lease>(
        "SELECT s.user_id,s.role_id,s.session_family,s.mode,s.workspace_id,s.cookie_digest,
                CASE WHEN s.ticket_expires_at>clock_timestamp() THEN s.ticket_digest END AS ticket_digest,
                w.connection_id,w.agent_id,w.root,w.home,w.git_paths,w.generation,w.connection_fingerprint
         FROM public.code_sessions s
         JOIN public.code_workspaces w ON w.id=s.workspace_id
         JOIN public.code_grants g ON g.workspace_id=w.id AND g.user_id=s.user_id
         JOIN public.users u ON u.id=s.user_id AND u.is_active AND u.auth_version=s.auth_version
         WHERE s.id=$1 AND (NOT s.role_bound OR s.role_id IS NOT NULL)
           AND (s.mode='read' OR g.mode='edit')
           AND (($2 AND s.state IN ('ready','closed','failed')) OR
                ((s.state='ready' OR ($3 AND s.state='opening')) AND s.expires_at>clock_timestamp()
                 AND s.created_at + interval '1 day'>clock_timestamp()))
           AND EXISTS(SELECT FROM public.user_refresh_sessions f
                      WHERE f.user_id=s.user_id AND f.family_id=s.session_family
                      AND f.revoked_at IS NULL AND f.expires_at>clock_timestamp())
         FOR UPDATE OF s FOR SHARE OF g,u,w",
    ).bind(id).bind(resuming).bind(include_opening).fetch_optional(&mut **tx).await?.ok_or_else(denied)?;
    if !authorize::lock_any(tx, row.user_id, row.role_id, &["CODE_ACCESS"]).await? {
        return Err(denied());
    }
    Ok(row)
}

impl Lease {
    async fn connection(
        &self, state: &AppState, tx: &mut Transaction<'_, Postgres>,
    ) -> Result<(BoundConsole, CheckoutObservation), ApiError> {
        let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
        let console = BoundConsole::resolve(tx, self.connection_id, self.agent_id, key)
            .await.map_err(|e| match e {
                ConsoleError::Storage | ConsoleError::Transport => offline("Editor target unavailable"),
                _ => denied(),
            })?;
        let expected = CheckoutObservation {
            home: self.home.clone(),
            root: self.root.clone(),
            git_paths: self.git_paths.0.clone(),
            generation: self.generation.clone(),
            connection_fingerprint: self.connection_fingerprint.clone(),
        };
        // Never send the saved path to a different SSH account.
        if !console.matches(&expected) {
            return Err(denied());
        }
        Ok((console, expected))
    }

    async fn target(
        &self, state: &AppState, tx: &mut Transaction<'_, Postgres>,
    ) -> Result<(BoundConsole, RepositoryTarget), ApiError> {
        let (console, expected) = self.connection(state, tx).await?;
        let target = console.discover_repository(self.root.clone()).await
            .map_err(|e| match e {
                ConsoleError::Storage | ConsoleError::Transport => offline("Editor target unavailable"),
                _ => denied(),
            })?;
        if target.checkout != expected {
            return Err(denied());
        }
        Ok((console, target))
    }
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
    let lease = live(&mut tx, id, false).await?;
    let expected = lease.ticket_digest.as_deref().ok_or_else(denied)?;
    if body.ticket.is_empty() || !bool::from(expected.as_bytes().ct_eq(digest(&body.ticket).as_bytes())) {
        return Err(denied());
    }
    lease.target(&state, &mut tx).await?;
    live(&mut tx, id, false).await?;
    let cookie = credential()?;
    let changed = sqlx::query(
        "UPDATE public.code_sessions SET ticket_digest=NULL,ticket_expires_at=NULL,cookie_digest=$2
         WHERE id=$1 AND ticket_expires_at>clock_timestamp() AND expires_at>clock_timestamp()
           AND created_at + interval '1 day'>clock_timestamp()",
    ).bind(id).bind(digest(&cookie)).execute(&mut *tx).await?;
    if changed.rows_affected() != 1 {
        return Err(denied());
    }
    tx.commit().await?;
    Ok(cookie_response(id, &cookie, origin, json!({"url": format!("/api/code/gateway/{id}/editor/")})))
}

#[cfg(test)]
mod tests;
