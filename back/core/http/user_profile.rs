//! Read the profile for an active account and serve its immutable avatar URL.

use std::sync::Arc;

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_database::PgPool;
use galaris_i18n::t;
use galaris_params::ParameterEncryption;
use galaris_user::profile::{self, AvatarKey};
use serde_json::json;

use crate::{
    application_route::{ApplicationReads, reject_method, secure_routes},
    browser_login::{internal_error, issue, validation_error},
    readiness::HttpError,
};

pub(crate) fn router(reader: PgPool, encryption: Option<Arc<ParameterEncryption>>) -> Router {
    let routes = Router::new()
        .route("/api/auth/me", get(current_profile).head(reject_method).fallback(reject_method))
        .route("/api/auth/avatars/{avatar_key}", get(avatar).head(reject_method).fallback(reject_method))
        .with_state(ApplicationReads::with_encryption(reader, encryption));
    secure_routes(routes)
}

async fn current_profile(State(reads): State<ApplicationReads>, headers: HeaderMap) -> Response {
    // Both browser credentials and Personal tokens authorize this read. Any
    // stale signed role is irrelevant to the virtual `user` privilege.
    reads.authorized_identity(&headers, &["user"], |connection, identity| {
        Box::pin(profile::current(connection, identity.user_id))
    }).await
}

async fn avatar(State(reads): State<ApplicationReads>, Path(raw_key): Path<String>, headers: HeaderMap) -> Response {
    let Some(key) = AvatarKey::parse(&raw_key) else {
        return validation_error(vec![issue(json!(["path", "avatar_key"]), "uuid_parsing", "Input should be a valid UUID")]);
    };
    let Ok(mut connection) = reads.pool().acquire().await else { return internal_error() };
    match profile::avatar(&mut connection, key).await {
        Ok(Some(avatar)) => {
            let Ok(media_type) = HeaderValue::from_str(&avatar.media_type) else { return internal_error() };
            (
                [(header::CONTENT_TYPE, media_type), (header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable"))],
                avatar.content,
            ).into_response()
        }
        Ok(None) => {
            let (language, default) = reads.public_language(&mut connection, &headers).await;
            (StatusCode::NOT_FOUND, Json(HttpError { detail: t("user_api.errors.avatar_not_found", language, default) })).into_response()
        }
        Err(_) => internal_error(),
    }
}
