use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Multipart, Path, State, multipart::MultipartRejection},
    http::{HeaderMap, StatusCode, header},
    routing::{get, post},
};
use serde::Deserialize;
use sqlx::{Postgres, Transaction};

use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

use super::{
    archive::{self, InvalidArchive, VerifiedArchive},
    catalogue::mirror,
    manifest,
    provider::ProviderPolicy,
    registry::{self, Action, Detail, Error, InventoryEntry, Preview, Release},
};

const READ: &[&str] = &["PLUGIN_ACCESS", "PLUGIN_EDIT"];
const EDIT: &[&str] = &["PLUGIN_EDIT"];

pub(super) fn routes(policy: Result<ProviderPolicy, &'static str>) -> Router<AppState> {
    let samples = if policy.as_ref().is_ok_and(|config| config.is_dev) {
        super::samples::routes()
    } else {
        Router::new()
    };
    Router::new()
        .merge(samples)
        .merge(content_routes())
        .route("/api/plugins", get(inventory))
        .route("/api/plugins/catalog", get(catalogue))
        .route("/api/plugins/catalog/{digest}", get(download))
        .route("/api/plugins/{code}", get(detail))
        .route("/api/plugins/preview", post(preview))
        .route("/api/plugins/install", post(install))
        .route("/api/plugins/{code}/{version}/{operation}", post(change))
        .layer(DefaultBodyLimit::disable())
        .layer(Extension(policy))
}

fn unavailable(error: std::io::Error) -> ApiError {
    tracing::warn!(%error, "Plugin catalogue unavailable");
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "catalog_unavailable")
}

async fn catalogue(
    State(state): State<AppState>,
    Extension(config): Extension<Result<ProviderPolicy, &'static str>>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<Preview>>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, EDIT).await?;
    let policy = policy(config)?;
    let releases = mirror::list(policy.clone()).await.map_err(unavailable)?;
    registry::apply_revocations(&state.pool, &policy)
        .await
        .map_err(api_error)?;
    releases
        .into_iter()
        .map(|release| Preview::catalogue(release, &policy))
        .collect::<Result<Vec<_>, _>>()
        .map(Json)
        .map_err(api_error)
}

async fn download(
    State(state): State<AppState>,
    Extension(config): Extension<Result<ProviderPolicy, &'static str>>,
    actor: Actor,
    headers: HeaderMap,
    Path(digest): Path<String>,
) -> Result<impl axum::response::IntoResponse, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, EDIT).await?;
    if !manifest::digest(&digest) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_digest",
        ));
    }
    let policy = policy(config)?;
    let result = mirror::download(policy.clone(), digest)
        .await
        .map_err(unavailable)?;
    registry::apply_revocations(&state.pool, &policy)
        .await
        .map_err(api_error)?;
    let bytes = result.ok_or_else(|| api_error(Error::NotFound))?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/zip"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    ))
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
) -> Result<Json<Vec<InventoryEntry>>, ApiError> {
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
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_plugin_code",
        ));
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
    let preview = Preview::inspect(&bundle, &policy).await;
    Ok(Json(preview.map_err(api_error)?))
}

const PLUGIN_CACHE: crate::core::store::Invalidation = crate::core::store::Invalidation::tables(
    &["services", "connections", "connection_params", "skills", "skill_categories"],
);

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
    let mut changed = false;
    let release = registry::install(
        &mut db,
        &mut changed,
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
    PLUGIN_CACHE.commit_if(db, changed).await?;
    Ok(Json(release))
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Confirmation {
    Signed { host_identity: String },
    Sample { source: String },
}

async fn change(
    State(state): State<AppState>,
    Extension(config): Extension<Result<ProviderPolicy, &'static str>>,
    actor: Actor,
    Path((code, version, operation)): Path<(String, String, String)>,
    headers: HeaderMap,
    Json(body): Json<Confirmation>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, EDIT).await?;
    if !manifest::plugin_code(&code) || manifest::version(&version).is_none() {
        return Err(invalid_upload());
    }
    let action = match operation.as_str() {
        "activate" => Action::Activate,
        "deactivate" => Action::Deactivate,
        "remove" => Action::Remove,
        _ => return Err(invalid_upload()),
    };
    let host = match &body {
        Confirmation::Signed { host_identity } if manifest::digest(host_identity) => {
            Some(host_identity.as_str())
        }
        Confirmation::Sample { source } if source == "development_sample" => None,
        _ => return Err(invalid_upload()),
    };
    let policy = policy(config)?;
    let mut db = writer(&state, &actor, &headers).await?;
    let mut changed = false;
    let selection = registry::change(
        &mut db,
        &mut changed,
        &policy,
        actor.user.id,
        &code,
        &version,
        action,
        host,
    )
    .await
    .map_err(api_error)?;
    let value = serde_json::to_value(selection).map_err(|_| ApiError::internal())?;
    PLUGIN_CACHE.commit_if(db, changed).await?;
    Ok(Json(value))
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
        headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer ut_"))
            .ok_or_else(|| ApiError::unauthenticated(headers))?;
        actor.lock_identity(&mut db, headers).await?;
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
            Some("file") => {
                let mut bytes = Vec::new();
                while let Some(part) = field.chunk().await.map_err(part_error)? {
                    if bytes.try_reserve(part.len()).is_err() {
                        return Err(api_error(Error::Archive(InvalidArchive::TooLarge)));
                    }
                    bytes.extend_from_slice(&part);
                }
                if file.as_ref().is_some_and(|other| other != &bytes) {
                    return Err(invalid_upload());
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
                if target.as_ref().is_some_and(|previous| previous != &value)
                    || !manifest::digest(&value)
                {
                    return Err(invalid_upload());
                }
                *target = Some(value);
            }
            Some("force") if install => {
                let value =
                    crate::core::http::query_flag(Some(&field.text().await.map_err(part_error)?))?;
                if force.is_some() && force != value {
                    return Err(invalid_upload());
                }
                force = value;
            }
            // An unrecognized form part carries no authority.
            _ => continue,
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

fn content_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/plugins/{code}/templates/{template_code}",
            get(template),
        )
        .route("/api/plugins/assets/{digest}/{filename}", get(asset))
}

async fn template(
    State(state): State<AppState>,
    Extension(config): Extension<Result<ProviderPolicy, &'static str>>,
    actor: Actor,
    headers: HeaderMap,
    Path((plugin, code)): Path<(String, String)>,
) -> Result<impl axum::response::IntoResponse, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, READ).await?;
    if !manifest::plugin_code(&plugin) || !manifest::plugin_code(&code) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_plugin_code",
        ));
    }
    let bytes = registry::content(&state.pool, &policy(config)?, Some(&plugin), None, &code)
        .await
        .map_err(api_error)?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/json".to_owned()),
            (header::CACHE_CONTROL, "no-store".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{code}.json\""),
            ),
        ],
        bytes,
    ))
}

async fn asset(
    State(state): State<AppState>,
    Extension(config): Extension<Result<ProviderPolicy, &'static str>>,
    Path((digest, filename)): Path<(String, String)>,
) -> Result<impl axum::response::IntoResponse, ApiError> {
    let code = filename
        .strip_suffix(".mjs")
        .ok_or_else(|| api_error(Error::NotFound))?;
    if !manifest::digest(&digest) || !manifest::plugin_code(code) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_asset",
        ));
    }
    let bytes = registry::content(&state.pool, &policy(config)?, None, Some(&digest), code)
        .await
        .map_err(api_error)?;
    Ok((
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    ))
}
