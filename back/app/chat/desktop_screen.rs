//! One-use requests addressed to the web session and Desktop tab that sent
//! the original message. The server never captures a screen.
use crate::{
    app::messenger::native_history,
    core::{
        authorize,
        http::{ApiError, AppState, query_flag},
        user::Actor,
    },
};
use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    routing::{delete, post},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use image::{ImageFormat, ImageReader};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use std::{io::Cursor, time::Duration};
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) mod consent;
mod observation;
mod session;
pub(crate) use observation::Observation;

const HEADER: &str = "x-galaris-chat-desktop";
const SEND: &str = "CHAT_SEND";
type Tx<'a> = Transaction<'a, Postgres>;

async fn wake(tx: &mut Tx<'_>) -> Result<(), sqlx::Error> {
    crate::core::websocket::notify(tx, "desktop_screen.wake", None, serde_json::Value::Null).await
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/chat/desktop-screen/poll", post(poll))
        .route("/api/chat/desktop-screen", delete(disconnect))
        .route(
            "/api/chat/desktop-screen/{identifier}/complete",
            post(complete),
        )
}

fn source(user: i32, family: &str, key: &str) -> Option<Uuid> {
    if key.len() != 43
        || !key
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return None;
    }
    let digest = Sha256::digest(format!("{user}:{family}:{key}"));
    Uuid::from_slice(&digest[..16]).ok()
}

pub(super) fn identity(actor: &Actor, headers: &HeaderMap) -> Option<Uuid> {
    let mut keys = headers.get_all(HEADER).iter();
    let key = keys.next()?.to_str().ok()?;
    if keys.next().is_some() || !actor.web_session {
        return None;
    }
    source(actor.user.id, actor.session_family.as_deref()?, key)
}

pub(super) async fn live_source(
    tx: &mut Tx<'_>,
    actor: &Actor,
    id: Option<Uuid>,
) -> Result<Option<Uuid>, sqlx::Error> {
    let Some(id) = id else { return Ok(None) };
    sqlx::query_scalar(
        "SELECT id FROM chat_desktop_screen_sessions
        WHERE id=$1 AND user_id=$2 AND web_family=$3 AND expires_at>clock_timestamp() FOR SHARE",
    )
    .bind(id)
    .bind(actor.user.id)
    .bind(&actor.session_family)
    .fetch_optional(&mut **tx)
    .await
}

fn denied() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Forbidden")
}
fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Not Found")
}

async fn authorize(state: &AppState, actor: &Actor, headers: &HeaderMap) -> Result<(), ApiError> {
    actor.require_web_session(headers)?;
    authorize::require_any(&state.pool, actor, headers, &[SEND]).await
}

async fn check_grant(tx: &mut Tx<'_>, actor: &Actor) -> Result<(), ApiError> {
    authorize::lock_grant_language(tx, actor, &[SEND]).await?.ok_or_else(denied)?;
    Ok(())
}

#[derive(Deserialize)]
struct Poll {
    initialize: Option<String>,
    active: Option<String>,
    room: Option<Uuid>,
    agent: Option<i32>,
    relay: Option<Uuid>,
}

#[derive(Serialize, sqlx::FromRow)]
struct Request {
    id: Uuid,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    expires_at: DateTime<Utc>,
    agent: String,
    reason: String,
    #[serde(skip)]
    room_id: Uuid,
    #[serde(skip)]
    session_id: Uuid,
}

#[derive(Deserialize)]
pub(crate) struct Control {
    room: Uuid,
    agent: i32,
    key: String,
}

impl Control {
    fn tab(&self, actor: &Actor) -> Result<Uuid, ApiError> {
        source(actor.user.id, actor.session_family.as_deref().ok_or_else(denied)?, &self.key)
            .ok_or_else(denied)
    }

    pub(crate) async fn bind(
        &self, state: &AppState, actor: &Actor, headers: &HeaderMap, relay: Uuid,
    ) -> Result<String, ApiError> {
        actor.require_web_session(headers)?;
        let mut tx = state.pool.begin().await?;
        super::access::require(&mut tx, actor, headers, SEND, |_| denied()).await?;
        let id = self.tab(actor)?;
        if native_history::direct_room_agent(&mut tx, self.room, actor.user.id).await? != Some(self.agent) {
            return Err(denied());
        }
        let key = state.encryption.as_deref().ok_or_else(denied)?;
        let grant = crate::app::services::external_mcp::desktop::resolve(
            &mut tx, key, self.agent, actor.user.id, self.room, id, Some((relay, headers)),
        ).await?.ok_or_else(denied)?;
        let owner = grant.binding().0;
        let binding = hex::encode(Sha256::digest(owner));
        session::register(&mut tx, actor, id, session::Open::Control(binding)).await?;
        tx.commit().await?;
        Ok(hex::encode(owner))
    }

    pub(crate) async fn renew(&self, state: &AppState, actor: &Actor) -> Result<(), ApiError> {
        let id = self.tab(actor)?;
        let mut tx = state.pool.begin().await?;
        check_grant(&mut tx, actor).await?;
        let key = state.encryption.as_deref().ok_or_else(denied)?;
        if consent::bound_control(&mut tx, key, id, actor.user.id, self.room, self.agent)
                .await.map_err(|_| ApiError::internal())?.is_none()
        {
            return Err(denied());
        }
        // Message admission locks the room before reading the tab FOR SHARE.
        // Wait for that room with a compatible read lock, then update the tab.
        session::renew(&mut tx, actor, &[id], true).await?;
        tx.commit().await?;
        Ok(())
    }

    pub(crate) async fn release(&self, state: &AppState, actor: &Actor) -> Result<(), ApiError> {
        session::release(&state.pool, &[self.tab(actor)?], session::Owner::Control(actor)).await
    }
}

async fn poll(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<Poll>,
) -> Result<(HeaderMap, Json<Option<Request>>), ApiError> {
    actor.require_web_session(&headers)?;
    let mut tx = state.pool.begin().await?;
    super::access::require(&mut tx, &actor, &headers, SEND, |_| denied()).await?;
    let id = identity(&actor, &headers).ok_or_else(denied)?;
    let initialize = query_flag(query.initialize.as_deref())?.unwrap_or(false);
    let active = query
        .active
        .as_deref()
        .map(Uuid::parse_str)
        .transpose()
        .map_err(|_| {
            ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Invalid request identifier",
            )
        })?;
    if query.room.is_some() || query.agent.is_some() || query.relay.is_some() {
        return Err(denied());
    }
    session::register(&mut tx, &actor, id, session::Open::Poll).await?;
    tx.commit().await?;
    let request = if initialize {
        None
    } else {
        session::wait(&state, &actor, id, active).await?
    };
    Ok((HeaderMap::new(), Json(request)))
}

async fn disconnect(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    authorize(&state, &actor, &headers).await?;
    if let Some(id) = identity(&actor, &headers) {
        session::release(&state.pool, &[id], session::Owner::Poll(&actor)).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

fn valid_jpeg(data: &[u8]) -> bool {
    let mut reader = ImageReader::with_format(Cursor::new(data), ImageFormat::Jpeg);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(crate::core::allocation_capacity() as u64);
    reader.limits(limits);
    reader.decode().is_ok()
}

async fn complete(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Body,
) -> Result<StatusCode, ApiError> {
    authorize(&state, &actor, &headers).await?;
    let tab = identity(&actor, &headers).ok_or_else(denied)?;
    let request = Uuid::parse_str(&id).map_err(|_| {
        ApiError::path_validation("identifier", "uuid_parsing", "Input should be a valid UUID")
    })?;
    let data = crate::core::http::read_body(body).await?;
    submit(&state, &actor, &headers, tab, request, data.into()).await
}

async fn submit(
    state: &AppState, actor: &Actor, headers: &HeaderMap, tab: Uuid, request: Uuid, data: axum::body::Bytes,
) -> Result<StatusCode, ApiError> {
    let ciphertext = if data.is_empty() {
        None
    } else {
        let invalid =
            || ApiError::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Unsupported Media Type");
        if headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            != Some("image/jpeg")
        {
            return Err(invalid());
        }
        let encryption = state.encryption.clone().ok_or_else(ApiError::internal)?;
        Some(
            tokio::task::spawn_blocking(move || {
                valid_jpeg(&data).then(|| encryption.encrypt(&STANDARD.encode(&data)))
            })
            .await
            .map_err(|_| ApiError::internal())?
            .ok_or_else(invalid)?,
        )
    };
    let mut tx = state.pool.begin().await?;
    check_grant(&mut tx, actor).await?;
    live_source(&mut tx, actor, Some(tab))
        .await?
        .ok_or_else(missing)?;
    let (room,outcome):(Uuid,Option<String>)=sqlx::query_as(
        "SELECT room_id,outcome FROM chat_desktop_screen_requests
         WHERE id=$1 AND session_id=$2 AND claimed_at IS NOT NULL AND expires_at>clock_timestamp() FOR UPDATE")
        .bind(request).bind(tab).fetch_optional(&mut *tx).await?.ok_or_else(missing)?;
    native_history::membership(&mut tx, room, actor.user.id)
        .await?
        .ok_or_else(missing)?;
    if outcome.is_none() {
        let status = if ciphertext.is_some() {
            "approved"
        } else {
            "declined"
        };
        sqlx::query(
            "UPDATE chat_desktop_screen_requests SET outcome=$2,image_ciphertext=$3 WHERE id=$1",
        )
        .bind(request)
        .bind(status)
        .bind(ciphertext)
        .execute(&mut *tx)
        .await?;
        wake(&mut tx).await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn prune(pool: &PgPool) -> Result<(), sqlx::Error> {
    // Cascading foreign keys handle requests on a retired session.
    sqlx::query(
        "WITH expired AS (
           DELETE FROM chat_desktop_screen_sessions WHERE expires_at<=clock_timestamp() RETURNING id
         )
         DELETE FROM chat_desktop_screen_requests
         WHERE expires_at<=clock_timestamp() AND session_id NOT IN (SELECT id FROM expired)",
    )
        .execute(pool)
        .await?;
    Ok(())
}

pub(crate) async fn serve_expiry(pool: PgPool, shutdown: CancellationToken) {
    let mut interval = tokio::time::interval(Duration::from_secs(30));
    loop {
        tokio::select! {
            _=shutdown.cancelled()=>return,
            _=interval.tick()=>if prune(&pool).await.is_err(){tracing::warn!("Desktop screen expiry will retry")},
        }
    }
}

#[test]
fn desktop_source_matches_the_existing_binary_uuid_contract() {
    let key = "a".repeat(43);
    let id = source(37, "synthetic-family", &key);
    assert_eq!(
        id,
        Some(uuid::uuid!("3997fd20-2d00-dc34-7997-ef720739f0cb"))
    );
    assert_ne!(id, source(38, "synthetic-family", &key));
    assert_ne!(id, source(37, "other-family", &key));
    assert_eq!(source(37, "synthetic-family", &key.replace('a', "+")), None);
}
