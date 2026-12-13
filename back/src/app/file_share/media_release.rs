//! Release a player without touching another file's scoped session cookie.
use axum::{
    Router,
    extract::Path,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::delete,
};
use uuid::Uuid;

use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/file-share/browser/media/{identifier}",
        delete(release),
    )
}

async fn release(_actor: Actor, Path(identifier): Path<String>) -> Result<Response, ApiError> {
    let identifier = Uuid::parse_str(&identifier).map_err(|_| {
        ApiError::path_validation("identifier", "uuid_parsing", "Input should be a valid UUID")
    })?;
    let cookie = format!(
        "galaris_file_media=\"\"; Max-Age=0; Path=/api/file-share/browser/media/{identifier}; SameSite=lax"
    );
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response())
}
