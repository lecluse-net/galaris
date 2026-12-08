//! Replace the owner's rules for a personal folder without republishing received documents.

use super::*;
use crate::app::document::manager_projection::replace_folder_intent;
use crate::app::{
    agent::share_directory::directory,
    share::{Kind, Policy, State as SharingState, Update, UpdateError},
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/documents/tags/{tag_id}/sharing", put(replace))
}

async fn replace(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    body: Result<Json<Update>, JsonRejection>,
) -> Result<Json<SharingState>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    let Json(update) = body.map_err(|_| invalid("Invalid sharing request"))?;
    if update.expected_lock_version < 1 || update.grants.iter().any(|grant| grant.id < 1) {
        return Err(invalid("Invalid sharing request"));
    }

    let mut tx = tree_write(&state, &actor, &headers).await?;
    let user = actor.user.id;
    let (share, version): (Uuid, i32) = sqlx::query_as(
        "SELECT t.share_id,t.lock_version FROM public.document_tags t
         JOIN public.share_configs s ON s.id=t.share_id AND s.resource_kind='document'
         WHERE t.id=$1 AND t.user_id=$2 AND t.deleted_at IS NULL AND s.deleted_at IS NULL
         FOR UPDATE OF t,s",
    )
    .bind(id)
    .bind(user)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| not_found(&headers))?;
    if version != update.expected_lock_version || version == i32::MAX {
        return Err(conflict());
    }

    let owner = Some((Kind::User, user));
    let candidates = directory(&mut tx).await?;
    let policy = Policy::read(&mut tx, share, "document")
        .await?
        .ok_or_else(|| not_found(&headers))?;
    let current = policy.state(&candidates, owner, true, version);
    replace_folder_intent(&mut tx, id, user, &current, update)
        .await
        .map_err(update_error)?;
    // Effective projection may already have advanced this version. Even a
    // replacement masked by an ancestor consumes the edited folder's version.
    let version = sqlx::query_scalar(
        "UPDATE public.document_tags SET lock_version=greatest(lock_version,$2::integer+1),
                updated_at=clock_timestamp(),updated_by=$3 WHERE id=$1 RETURNING lock_version",
    )
    .bind(id)
    .bind(version)
    .bind(user)
    .fetch_one(&mut *tx)
    .await?;
    let policy = Policy::read(&mut tx, share, "document")
        .await?
        .ok_or_else(|| not_found(&headers))?;
    let response = policy.state(&candidates, owner, true, version);
    websocket::notify(&mut tx, "document.invalidate", None, json!({})).await?;
    tx.commit().await?;
    Ok(Json(response))
}

fn not_found(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            [
                "Folder not found.",
                "Dossier introuvable.",
                "未找到文件夹。",
            ],
        ),
    )
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn conflict() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "Folder sharing changed; reload and retry",
    )
}

fn update_error(error: UpdateError) -> ApiError {
    match error {
        UpdateError::NotManager => {
            ApiError::new(StatusCode::FORBIDDEN, "Only the owner can manage sharing")
        }
        UpdateError::Conflict => conflict(),
        UpdateError::UnknownRecipient => {
            ApiError::new(StatusCode::NOT_FOUND, "Collaborator not found")
        }
        UpdateError::Invalid(message) => invalid(message),
        UpdateError::Database(cause) => cause.into(),
    }
}
