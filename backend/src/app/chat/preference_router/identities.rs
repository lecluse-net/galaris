use super::*;
use crate::app::messenger::native_recipients::{self, IdentityMapping};
use axum::routing::{get, put};

pub(super) fn profile_routes() -> Router<AppState> {
    Router::new().route("/api/chat/identities", get(list))
}

pub(super) fn mutation_routes() -> Router<AppState> {
    Router::new().route("/api/chat/identities/{service_id}", put(link).delete(unlink))
}

async fn list(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
) -> Result<Json<Vec<IdentityMapping>>, ApiError> {
    let mut db = authorized(&state, &actor, &headers).await?;
    let result = native_recipients::identities(&mut db, actor.user.id).await?;
    db.commit().await?;
    Ok(Json(result))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MappingUpdate {
    external_id: String,
}

async fn link(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(service): Path<i32>,
    input: Result<Json<MappingUpdate>, JsonRejection>,
) -> Result<Json<IdentityMapping>, ApiError> {
    use native_preferences::Link;

    let mut db = authorized(&state, &actor, &headers).await?;
    let Json(input) = input.map_err(|_| invalid(&headers))?;
    if input.external_id.chars().count() > 512 {
        return Err(ApiError::body_validation(
            "external_id",
            "string_too_long",
            "String should have at most 512 characters",
        ));
    }
    let external = input.external_id.trim();
    if external.is_empty() || external.contains('\0') {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "An external Messenger identity is required.",
        ));
    }
    match native_preferences::link_identity(&mut db, actor.user.id, service, external).await? {
        Link::Unavailable => Err(ApiError::new(StatusCode::NOT_FOUND, "Resource not found.")),
        Link::Conflict => Err(ApiError::new(
            StatusCode::CONFLICT,
            "This external identity is already linked to another user.",
        )),
        Link::Linked(mapping) => {
            db.commit().await?;
            Ok(Json(mapping))
        }
    }
}

async fn unlink(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(service): Path<i32>,
) -> Result<Json<Mutation>, ApiError> {
    let mut db = authorized(&state, &actor, &headers).await?;
    native_recipients::unlink_identity(&mut db, actor.user.id, service).await?;
    db.commit().await?;
    Ok(Json(Mutation { ok: true }))
}
