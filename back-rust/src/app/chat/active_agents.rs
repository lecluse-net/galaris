//! Activity indicators for the current user's personal text conversations.

use axum::{Json, Router, extract::State, http::HeaderMap, routing::get};

use super::recipients_router::authorize_snapshot;
use crate::{
    app::agent::dialogue::human_dialogue_scope,
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/api/chat/rooms/active-agents", get(read))
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<i32>>, ApiError> {
    let mut db = authorize_snapshot(&state, &actor, &headers, &["CHAT_ACCESS"]).await?;
    let allowed = human_dialogue_scope(&mut db, actor.user.id, actor.role_id).await?;
    // A management grant widens dialogue scope, never personal room membership.
    // Only the native service has a stable, locally assigned user:<id> alias.
    let agents = sqlx::query_scalar(
        "SELECT DISTINCT c.agent_id
         FROM public.messenger_users u
         JOIN public.messenger_room_users m ON m.user_id = u.id
         JOIN public.messenger_rooms r ON r.id = m.room_id
         JOIN public.connections c ON c.id = r.connection_id AND c.service_id = u.service_id
         JOIN public.services s ON s.id = c.service_id
         WHERE c.agent_id = ANY($2) AND r.conversation_type = 'text' AND s.code <> 'mail'
           AND r.deleted_at IS NULL AND u.deleted_at IS NULL AND NOT u.is_ai
           AND (u.galaris_user_id = $1 OR (s.code = 'chat' AND u.galaris_user_id IS NULL
                AND u.external_id = 'user:' || $1::integer::text))
           AND r.id IN (
             SELECT room_id FROM public.conversation_rounds
             WHERE voice_session_id IS NULL AND status IN ('FROZEN', 'CLAIMED', 'RUNNING')
               AND NOT contact_authorization_pending
               AND (control_action IS NULL OR control_action = 'respond')
             UNION ALL
             SELECT ds.room_id FROM public.deep_sessions ds
             JOIN public.deep_submissions sub ON sub.session_id = ds.id
             WHERE ds.closed_at IS NULL AND sub.state IN ('queued', 'running', 'steering')
               AND NOT sub.stop_requested
           )
         ORDER BY c.agent_id",
    )
    .bind(actor.user.id)
    .bind(&allowed)
    .fetch_all(&mut *db)
    .await?;
    db.commit().await?;
    Ok(Json(agents))
}

#[cfg(test)]
mod tests;
