//! Resource-scoped media playback. Every range revalidates the live session,
//! role, selected agent and the backing provider authorization.
use super::{
    ManagedDownload,
    console_browser::reads::{self, Source},
    downloads, managed,
};
use crate::core::{
    authorize,
    http::{
        ApiError, AppState,
        file_response::{self, Disposition, Representation},
    },
    params,
    storage::configured_file_root,
    user::Actor,
};
use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use chrono::Utc;
use hmac::{Hmac, Mac};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::Sha256;
use std::path::PathBuf;
use uuid::Uuid;

const TTL: i64 = 21600;
const BASE: &str = "/api/file-share/browser/media";

#[derive(Clone)]
struct Root(Option<PathBuf>);

pub(super) fn routes() -> Router<AppState> {
    routes_with_root(configured_file_root())
}

fn routes_with_root(root: Option<PathBuf>) -> Router<AppState> {
    Router::new()
        .route(BASE, post(prepare))
        .route("/api/file-share/browser/media/{identifier}", get(read))
        .layer(Extension(Root(root)))
}

#[derive(Deserialize)]
struct Selection {
    agent_id: i32,
    uri: String,
    #[serde(default)]
    management: bool,
}

#[derive(Deserialize, Serialize)]
struct Grant {
    user_id: i32,
    auth_version: i32,
    role_id: Option<i32>,
    family: String,
    agent_id: i32,
    uri: String,
    management: bool,
    aud: Uuid,
    exp: i64,
}

fn unauthenticated() -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        "Media access expired or unavailable",
    )
}

fn unavailable() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Media unavailable")
}

fn derive(secret: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("HMAC accepts any key size");
    mac.update(b"file-share-browser-media-v1");
    hex::encode(mac.finalize().into_bytes())
}

async fn key(state: &AppState) -> Result<String, ApiError> {
    let encryption = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let secret = params::auth_key(&state.pool, encryption)
        .await
        .map_err(|_| ApiError::internal())?;
    Ok(derive(secret.as_bytes()))
}

fn validate(token: &str, key: &str, id: Uuid) -> Result<Grant, ApiError> {
    let mut validation = Validation::new(Algorithm::HS256);
    validation.leeway = 0;
    validation.set_audience(&[id.to_string()]);
    validation.set_required_spec_claims(&["aud", "exp"]);
    let grant = decode::<Grant>(
        token,
        &DecodingKey::from_secret(key.as_bytes()),
        &validation,
    )
    .map_err(|_| unauthenticated())?
    .claims;
    if grant.exp <= Utc::now().timestamp() || grant.aud != id {
        return Err(unauthenticated());
    }
    Ok(grant)
}

async fn open(state: &AppState, root: Root, grant: &Grant) -> Result<ManagedDownload, ApiError> {
    let id = managed::file_id(&grant.uri).ok_or_else(unavailable)?;
    let mut db = state.pool.begin().await?;
    if sqlx::query_scalar::<_,i32>(
        "SELECT u.id FROM public.users u JOIN public.user_refresh_sessions s ON s.user_id=u.id
        WHERE u.id=$1 AND u.is_active AND NOT u.invitation_pending AND u.auth_version=$2
        AND s.family_id=$3 AND s.revoked_at IS NULL AND s.expires_at>clock_timestamp() FOR SHARE OF u,s")
        .bind(grant.user_id).bind(grant.auth_version).bind(&grant.family)
        .fetch_optional(&mut *db).await?.is_none(){
        return Err(unauthenticated());
    }
    if !authorize::lock_any(
        &mut db,
        grant.user_id,
        grant.role_id,
        &["FILE_ACCESS", "FILE_EDIT"],
    )
    .await?
    {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Media access denied"));
    }
    let global =
        authorize::lock_any(&mut db, grant.user_id, grant.role_id, &["AGENT_MANAGE_ALL"]).await?;
    if sqlx::query_scalar::<_,i32>(
        "SELECT id FROM public.agents WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3) FOR SHARE")
        .bind(grant.agent_id).bind(grant.user_id).bind(global)
        .fetch_optional(&mut *db).await?.is_none(){
        return Err(unavailable());
    }
    let file = downloads::open(
        &mut db,
        &root.0.ok_or_else(unavailable)?,
        grant.agent_id,
        id,
    )
    .await?;
    db.commit().await?;
    Ok(file)
}

async fn prepare(
    State(state): State<AppState>,
    actor: Actor,
    Query(query): Query<Selection>,
    Extension(root): Extension<Root>,
) -> Result<Response, ApiError> {
    let id = Uuid::new_v4();
    let family = actor.session_family.clone().ok_or_else(unauthenticated)?;
    let grant = Grant {
        user_id: actor.user.id,
        role_id: actor.role_id,
        auth_version: actor.auth_version,
        family,
        agent_id: query.agent_id,
        uri: query.uri,
        management: query.management,
        aud: id,
        exp: Utc::now().timestamp() + TTL,
    };
    let source = reads::source(&state, grant.agent_id, &grant.uri).await?;
    let (video, ranges) = if matches!(source, Source::File) {
        let file = open(&state, root, &grant).await?;
        (file.media_type.starts_with("video/"), true)
    } else {
        let info =
            reads::describe(&state, &actor, grant.agent_id, &grant.uri, grant.management).await?;
        (
            info["is_collection"] != true
                && info["media_type"]
                    .as_str()
                    .is_some_and(|m| m.starts_with("video/"))
                && info["capabilities"]
                    .as_array()
                    .is_some_and(|items| items.iter().any(|c| c == "read")),
            info["size"].as_u64().is_some()
                && matches!(source, Source::Console | Source::Connected | Source::Https),
        )
    };
    if !video {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Select a readable video",
        ));
    }
    if !ranges {
        return Ok(Json(json!({"url":null})).into_response());
    }
    let token = encode(
        &Header::default(),
        &grant,
        &EncodingKey::from_secret(key(&state).await?.as_bytes()),
    )
    .map_err(|_| ApiError::internal())?;
    let path = format!("{BASE}/{id}");
    let secure = if state.secure_cookies { "; Secure" } else { "" };
    let cookie = format!(
        "galaris_file_media={token}; HttpOnly; Max-Age={TTL}; Path={path}; SameSite=Strict{secure}"
    );
    if cookie.len() > 4096 {
        return Ok(Json(json!({"url":null})).into_response());
    }
    Ok((
        [
            (header::SET_COOKIE, cookie),
            (header::CACHE_CONTROL, "private, no-store".to_string()),
        ],
        Json(json!({"url":path})),
    )
        .into_response())
}

async fn read(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    method: Method,
    headers: HeaderMap,
    Extension(root): Extension<Root>,
) -> Result<Response, ApiError> {
    let token = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|value| value.trim().strip_prefix("galaris_file_media="))
        .ok_or_else(unauthenticated)?;
    let grant = validate(token, &key(&state).await?, id)?;
    if !grant.uri.starts_with("file://") {
        let actor = live_actor(&state, &grant).await?;
        let response = tokio::time::timeout(std::time::Duration::from_secs(120), async {
            let response = reads::playback(
                &state,
                &actor,
                grant.agent_id,
                &grant.uri,
                &headers,
                method == Method::HEAD,
            )
            .await?;
            if method == Method::HEAD
                || !response.status().is_success()
                || response
                    .headers()
                    .get(header::CONTENT_LENGTH)
                    .is_some_and(|v| v == "0")
            {
                return Ok::<_, ApiError>(response);
            }
            // Catch provider errors before the player sees a successful status.
            use axum::body::Body;
            use futures_util::{StreamExt, stream};
            let (parts, body) = response.into_parts();
            let mut chunks = body.into_data_stream();
            let first = chunks.next().await.and_then(Result::ok).ok_or_else(|| {
                ApiError::new(StatusCode::BAD_GATEWAY, "Resource provider unavailable")
            })?;
            let first = stream::once(std::future::ready(Ok::<_, axum::Error>(first)));
            Ok(Response::from_parts(
                parts,
                Body::from_stream(first.chain(chunks)),
            ))
        })
        .await
        .map_err(|_| ApiError::new(StatusCode::GATEWAY_TIMEOUT, "Resource provider timed out"))??;
        // A provider lookup can outlive a logout. Recheck before handing out bytes.
        live_actor(&state, &grant).await?;
        return Ok(response);
    }
    let file = open(&state, root, &grant).await?;
    if !file.media_type.starts_with("video/") {
        return Err(unavailable());
    }
    stream(file, headers).await
}

async fn live_actor(state: &AppState, grant: &Grant) -> Result<Actor, ApiError> {
    use crate::core::user::{PROFILE_COLUMNS, Profile};
    let user=sqlx::query_as::<_,Profile>(&format!(
        "SELECT {PROFILE_COLUMNS} FROM public.users
         WHERE users.id=$1 AND users.is_active AND NOT users.invitation_pending AND users.auth_version=$2
         AND EXISTS(SELECT FROM public.user_refresh_sessions s WHERE s.user_id=users.id
             AND s.family_id=$3 AND s.revoked_at IS NULL AND s.expires_at>clock_timestamp())"))
        .bind(grant.user_id).bind(grant.auth_version).bind(&grant.family)
        .fetch_optional(&state.pool).await?.ok_or_else(unauthenticated)?;
    if grant.exp <= Utc::now().timestamp() {
        return Err(unauthenticated());
    }
    Ok(Actor {
        user,
        role_id: grant.role_id,
        session_family: Some(grant.family.clone()),
        auth_version: grant.auth_version,
        web_session: true,
        api_token_hash: None,
        api_token_label: None,
    })
}

// The browser contract rejects multipart and malformed ranges with 416.
// Normalize large offsets before handing off to the common bounded file stream.
fn normalized(value: &str, size: u64) -> Option<String> {
    let (start, end) = value.strip_prefix("bytes=")?.split_once('-')?;
    let parse = |s: &str| -> Option<u64> {
        if s.len() > 20 || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Some(s.parse::<u128>().ok()?.min(u128::from(size)) as u64)
    };
    let last = size.checked_sub(1)?;
    let (first, last) = if start.is_empty() {
        (size - parse(end)?, last)
    } else {
        (
            parse(start)?,
            if end.is_empty() {
                last
            } else {
                parse(end)?.min(last)
            },
        )
    };
    (first <= last).then(|| format!("bytes={first}-{last}"))
}

async fn stream(file: ManagedDownload, mut headers: HeaderMap) -> Result<Response, ApiError> {
    if let Some(value) = headers.get(header::RANGE)
        && headers
            .get(header::IF_RANGE)
            .is_none_or(|tag| tag.as_bytes() == format!("\"{}\"", file.sha256).as_bytes())
    {
        let range = value
            .to_str()
            .ok()
            .and_then(|s| normalized(s, file.size))
            .filter(|_| headers.get_all(header::RANGE).iter().count() == 1);
        let Some(range) = range else {
            return Ok((
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE, format!("bytes */{}", file.size))],
            )
                .into_response());
        };
        headers.insert(
            header::RANGE,
            HeaderValue::from_str(&range).map_err(|_| ApiError::internal())?,
        );
    }
    let mut response = file_response::serve(
        file.file,
        Representation {
            name: &file.name,
            media_type: &file.media_type,
            size: file.size,
            sha256: &file.sha256,
            disposition: Disposition::Inline,
            content_security_policy: None,
        },
        &headers,
    )
    .await?;
    response
        .headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(response)
}

#[cfg(test)]
mod tests;

/// Bounded, single-range selection shared by seekable remote providers.
#[derive(Clone, Copy)]
pub(super) struct Span {
    pub first: u64,
    pub length: u64,
    size: u64,
    partial: bool,
}

impl Span {
    pub(super) fn select(headers: &HeaderMap, size: u64, etag: Option<&str>) -> Option<Self> {
        let selected = headers.contains_key(header::RANGE)
            && headers
                .get(header::IF_RANGE)
                .is_none_or(|tag| Some(tag.as_bytes()) == etag.map(str::as_bytes));
        if !selected {
            return Some(Self {
                first: 0,
                length: size,
                size,
                partial: false,
            });
        }
        if headers.get_all(header::RANGE).iter().count() != 1 {
            return None;
        }
        let value = normalized(headers.get(header::RANGE)?.to_str().ok()?, size)?;
        let (first, length) = super::console_browser::content::parse_range(&value, size)?;
        Some(Self {
            first,
            length,
            size,
            partial: true,
        })
    }

    pub(super) fn response(
        self,
        media: &str,
        etag: Option<&str>,
        body: axum::body::Body,
    ) -> Result<Response, ApiError> {
        if !media.starts_with("video/") {
            return Err(unavailable());
        }
        let mut reply = Response::builder()
            .header(header::CONTENT_TYPE, media)
            .header(header::CONTENT_LENGTH, self.length)
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CACHE_CONTROL, "private, no-store")
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .header("x-accel-buffering", "no");
        if let Some(tag) = etag {
            reply = reply.header(header::ETAG, tag);
        }
        if self.partial {
            reply = reply.status(StatusCode::PARTIAL_CONTENT).header(
                header::CONTENT_RANGE,
                format!(
                    "bytes {}-{}/{}",
                    self.first,
                    self.first + self.length - 1,
                    self.size
                ),
            );
        }
        reply.body(body).map_err(|_| ApiError::internal())
    }
}
