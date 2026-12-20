use super::*;
use crate::{
    app::messenger::native_resources::files::{self, Attachment},
    core::{
        http::file_response::{self, Disposition, Representation},
        storage::{DiskIdentity, configured_file_root},
    },
};
use axum::response::Response;

const PATH: &str = "/api/chat/rooms/{room_id}/files/{file_id}";

pub(super) fn rename_routes() -> Router<AppState> {
    Router::new().route(PATH, axum::routing::patch(rename))
}

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        PATH,
        get(download).patch(rename),
    )
}

#[derive(Deserialize)]
struct Viewer {
    agent_id: Option<i32>,
}

fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Resource not found.")
}

async fn download(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((room, file)): Path<(Uuid, Uuid)>,
    Query(viewer): Query<Viewer>,
) -> Result<Response, ApiError> {
    let mut db = state.pool.begin().await?;
    access::require(&mut db, &actor, &headers, ACCESS, forbidden).await?;
    if viewer.agent_id.is_some_and(|id| id < 1) {
        return Err(invalid_filters(&headers));
    }
    room_agent(&mut db, room, &actor, &headers, viewer.agent_id).await?;
    let item = files::attachment(&mut db, room, file, actor.user.id, viewer.agent_id, None)
        .await?
        .ok_or_else(missing)?;
    let root = configured_file_root().ok_or_else(missing)?;
    let size = u64::try_from(item.size).map_err(|_| missing())?;
    let disk = DiskIdentity::select(&mut db, &root)
        .await
        .map_err(|_| missing())?;
    let handle = disk
        .open_for_stream(item.id, size)
        .await
        .map_err(|_| missing())?;
    db.commit().await?;
    file_response::serve(
        tokio::fs::File::from_std(handle),
        Representation {
            name: &item.name,
            media_type: &item.mime_type,
            size,
            sha256: &item.sha256,
            disposition: Disposition::Attachment,
            content_security_policy: None,
        },
        &headers,
    )
    .await
}

#[derive(Deserialize)]
struct Rename {
    name: String,
}

async fn rename(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((room, file)): Path<(Uuid, Uuid)>,
    Json(body): Json<Rename>,
) -> Result<Json<Attachment>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &["CHAT_SEND"]).await?;
    let name = crate::core::storage::display_name(&body.name)
        .ok_or_else(|| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid file name."))?;
    let mut db = state.pool.begin().await?;
    // Historical membership permits downloads. Renaming requires the
    // direct room owner and live permission to contact its agent.
    let agent = native_history::direct_room_agent(&mut db, room, actor.user.id)
        .await?
        .ok_or_else(|| forbidden(&headers))?;
    if authorize::lock_grant_language(&mut db, &actor, &["CHAT_SEND"])
        .await?
        .is_none()
        || !lock_human_dialogue_for_role(&mut db, agent, actor.user.id, actor.role_id)
            .await?
    {
        return Err(forbidden(&headers));
    }
    let item = files::attachment(&mut db, room, file, actor.user.id, None, Some((name, actor.user.id)))
        .await?
        .ok_or_else(missing)?;
    db.commit().await?;
    Ok(Json(item))
}

#[cfg(test)]
mod tests;
