use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Multipart, Path, State, multipart::MultipartRejection},
    http::{HeaderMap, StatusCode, header},
    routing::{get, post},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};

use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

use super::{
    archive::{self, InvalidArchive, MAX_UPLOAD_BYTES, VerifiedArchive},
    manifest,
    provider::ProviderPolicy,
    registry::{self, Action, Detail, Error, Preview, Release},
};

const READ: &[&str] = &["PLUGIN_ACCESS", "PLUGIN_EDIT"];
const EDIT: &[&str] = &["PLUGIN_EDIT"];

pub(super) fn routes(policy: Result<ProviderPolicy, &'static str>) -> Router<AppState> {
    Router::new()
        .route("/api/plugins", get(inventory))
        .route("/api/plugins/{code}", get(detail))
        .route("/api/plugins/preview", post(preview))
        .route("/api/plugins/install", post(install))
        .route("/api/plugins/{code}/{version}/{operation}", post(change))
        .layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES + 64 * 1024))
        .layer(Extension(policy))
}

fn policy(policy: Result<ProviderPolicy, &'static str>) -> Result<ProviderPolicy, ApiError> {
    policy.map_err(|reason| {
        tracing::warn!(reason, "Plugin publisher policy unavailable");
        ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "catalog_unavailable")
    })
}

async fn inventory(
    State(state): State<AppState>,
    Extension(config): Extension<Result<ProviderPolicy, &'static str>>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<Release>>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, READ).await?;
    Ok(Json(
        registry::inventory(&state.pool, &policy(config)?)
            .await
            .map_err(api_error)?,
    ))
}

async fn detail(
    State(state): State<AppState>,
    Extension(config): Extension<Result<ProviderPolicy, &'static str>>,
    actor: Actor,
    Path(code): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Detail>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, READ).await?;
    if !manifest::plugin_code(&code) {
        return Err(api_error(Error::NotFound));
    }
    Ok(Json(
        registry::detail(&state.pool, &policy(config)?, code)
            .await
            .map_err(api_error)?,
    ))
}

async fn preview(
    State(state): State<AppState>,
    Extension(config): Extension<Result<ProviderPolicy, &'static str>>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Multipart, MultipartRejection>,
) -> Result<Json<Preview>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, EDIT).await?;
    let policy = policy(config)?;
    let upload = read_upload(body, false).await?;
    let (_, bundle) = verify(upload.file, &policy).await?;
    Ok(Json(
        Preview::inspect(&bundle, &policy)
            .await
            .map_err(api_error)?,
    ))
}

async fn install(
    State(state): State<AppState>,
    Extension(config): Extension<Result<ProviderPolicy, &'static str>>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Multipart, MultipartRejection>,
) -> Result<Json<Release>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, EDIT).await?;
    let policy = policy(config)?;
    let upload = read_upload(body, true).await?;
    let (archive, bundle) = verify(upload.file, &policy).await?;
    let mut db = writer(&state, &actor, &headers).await?;
    let release = registry::install(
        &mut db,
        &policy,
        actor.user.id,
        &archive,
        &bundle,
        upload.digest.as_deref().ok_or_else(invalid_upload)?,
        upload.host_identity.as_deref().ok_or_else(invalid_upload)?,
        upload.force.unwrap_or(false),
    )
    .await
    .map_err(api_error)?;
    db.commit().await?;
    Ok(Json(release))
}

#[derive(Deserialize)]
struct Confirmation {
    host_identity: String,
}

async fn change(
    State(state): State<AppState>,
    Extension(config): Extension<Result<ProviderPolicy, &'static str>>,
    actor: Actor,
    Path((code, version, action)): Path<(String, String, Action)>,
    headers: HeaderMap,
    Json(body): Json<Confirmation>,
) -> Result<Json<Release>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, EDIT).await?;
    if !manifest::plugin_code(&code) || manifest::version(&version).is_none() {
        return Err(api_error(Error::NotFound));
    }
    if !manifest::digest(&body.host_identity) {
        return Err(invalid_upload());
    }
    let mut db = writer(&state, &actor, &headers).await?;
    let release = registry::change(
        &mut db,
        &policy(config)?,
        actor.user.id,
        &code,
        &version,
        action,
        &body.host_identity,
    )
    .await
    .map_err(api_error)?;
    db.commit().await?;
    Ok(Json(release))
}

async fn writer(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    let mut db = state.pool.begin().await?;
    registry::lock(&mut db).await.map_err(api_error)?;
    if actor.web_session {
        actor.lock_web_session(&mut db, headers).await?;
    }
    if !authorize::lock_any(&mut db, actor.user.id, actor.role_id, EDIT).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Missing privilege: ['PLUGIN_EDIT']",
        ));
    }
    if !actor.web_session {
        let token = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer ut_"))
            .ok_or_else(|| ApiError::unauthenticated(headers))?;
        let hash = hex::encode(Sha256::digest(format!("ut_{token}")));
        let token: Option<i32> = sqlx::query_scalar(
            "SELECT token.id FROM public.user_tokens token JOIN public.users u ON u.id=token.user_id
             WHERE token.user_id=$1 AND token.token_hash=$2 AND token.enabled AND NOT u.invitation_pending
             FOR SHARE OF token",
        ).bind(actor.user.id).bind(hash).fetch_optional(&mut *db).await?;
        if token.is_none() {
            return Err(ApiError::unauthenticated(headers));
        }
    }
    Ok(db)
}

async fn verify(
    file: Vec<u8>,
    policy: &ProviderPolicy,
) -> Result<(Vec<u8>, VerifiedArchive), ApiError> {
    let policy = policy.clone();
    tokio::task::spawn_blocking(move || {
        archive::read(&file, &policy.publishers).map(|archive| (file, archive))
    })
    .await
    .map_err(|_| ApiError::internal())?
    .map_err(|error| api_error(Error::Archive(error)))
}

struct Upload {
    file: Vec<u8>,
    digest: Option<String>,
    host_identity: Option<String>,
    force: Option<bool>,
}

fn invalid_upload() -> ApiError {
    api_error(Error::Archive(InvalidArchive::Invalid))
}

async fn read_upload(
    body: Result<Multipart, MultipartRejection>,
    install: bool,
) -> Result<Upload, ApiError> {
    let mut form = body.map_err(|_| invalid_upload())?;
    let mut file = None;
    let (mut digest, mut host_identity, mut force) = (None, None, None);
    let part_error = |error: axum::extract::multipart::MultipartError| {
        if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
            api_error(Error::Archive(InvalidArchive::TooLarge))
        } else {
            invalid_upload()
        }
    };
    while let Some(mut field) = form.next_field().await.map_err(part_error)? {
        match field.name() {
            Some("file") if file.is_none() => {
                let mut bytes = Vec::new();
                while let Some(part) = field.chunk().await.map_err(part_error)? {
                    if part.len() > MAX_UPLOAD_BYTES - bytes.len() {
                        return Err(api_error(Error::Archive(InvalidArchive::TooLarge)));
                    }
                    bytes.extend_from_slice(&part);
                }
                file = Some(bytes);
            }
            Some("digest" | "host_identity") if install => {
                let target = if field.name() == Some("digest") {
                    &mut digest
                } else {
                    &mut host_identity
                };
                let value = field.text().await.map_err(part_error)?;
                if target.is_some() || !manifest::digest(&value) {
                    return Err(invalid_upload());
                }
                *target = Some(value);
            }
            Some("force") if install && force.is_none() => {
                force = Some(match field.text().await.map_err(part_error)?.as_str() {
                    "true" | "1" => true,
                    "false" | "0" => false,
                    _ => return Err(invalid_upload()),
                });
            }
            _ => return Err(invalid_upload()),
        }
    }
    Ok(Upload {
        file: file.ok_or_else(invalid_upload)?,
        digest,
        host_identity,
        force,
    })
}

fn api_error(error: Error) -> ApiError {
    match error {
        Error::Archive(error) => {
            let (status, code) = match error {
                InvalidArchive::TooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "archive_too_large"),
                InvalidArchive::Invalid => (StatusCode::UNPROCESSABLE_ENTITY, "invalid_bundle"),
                InvalidArchive::Untrusted => {
                    (StatusCode::UNPROCESSABLE_ENTITY, "untrusted_publisher")
                }
                InvalidArchive::Signature => {
                    (StatusCode::UNPROCESSABLE_ENTITY, "invalid_signature")
                }
                InvalidArchive::Unsupported => (StatusCode::CONFLICT, "unsupported_runtime"),
                InvalidArchive::ProviderDefinition => {
                    (StatusCode::UNPROCESSABLE_ENTITY, "invalid_bundle")
                }
            };
            ApiError::new(status, code)
        }
        Error::Conflict(code) => ApiError::new(StatusCode::CONFLICT, code),
        Error::NotFound => ApiError::new(StatusCode::NOT_FOUND, "not_found"),
        Error::Forbidden => ApiError::new(StatusCode::FORBIDDEN, "force_forbidden"),
        Error::Database(error) => error.into(),
    }
}
