use super::*;
use crate::app::chat::recipients_router::authorize_snapshot;

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/api/chat/rooms/participants", get(read))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ParticipantsQuery {
    agent_id: Option<i32>,
    search: String,
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<ParticipantsQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<Vec<RoomParticipant>>, ApiError> {
    let mut db = authorize_snapshot(&state, &actor, &headers, &[ACCESS]).await?;
    let Query(query) = query.map_err(|_| invalid_filters(&headers))?;
    if !valid_search(&query.search) || query.agent_id.is_some_and(|id| id < 1) {
        return Err(invalid_filters(&headers));
    }
    let global = super::managed_view(&mut db, &actor, &headers, query.agent_id).await?;
    let participants = native_room_list::list_participants(
        &mut db,
        actor.user.id,
        query.agent_id,
        global,
        &query.search,
    )
    .await?;
    db.commit().await?;
    Ok(Json(participants))
}

#[cfg(test)]
#[path = "../tests/room_list_router/participants/mod.rs"]
mod tests;
