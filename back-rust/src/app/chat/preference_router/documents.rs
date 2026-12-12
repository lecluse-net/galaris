use super::*;
use crate::app::document;
use axum::routing::get;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/chat/documents/{document_id}/conversation",
        get(read).put(write),
    )
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Preference {
    // Explicit null clears a choice. An absent field must never clear it.
    #[serde(deserialize_with = "Option::deserialize")]
    room_id: Option<Uuid>,
}

async fn read(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(document): Path<Uuid>,
) -> Result<Json<Preference>, ApiError> {
    let mut db = authorized(&state, &actor, &headers).await?;
    let readers = document::chat_readers(&mut db, &actor, document).await?;
    let stored = sqlx::query_scalar::<_,Option<Uuid>>(
        "SELECT room_id FROM public.chat_document_conversations WHERE user_id=$1 AND document_id=$2",
    ).bind(actor.user.id).bind(document).fetch_optional(&mut *db).await?.flatten();
    let mut room_id = None;
    if let Some(room) = stored {
        if native_preferences::conversation_agent(&mut db, room, actor.user.id)
            .await?
            .is_some_and(|agent| readers.contains(&agent))
        {
            room_id = Some(room);
        }
    }
    db.commit().await?;
    Ok(Json(Preference { room_id }))
}

async fn write(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(document): Path<Uuid>,
    input: Result<Json<Preference>, JsonRejection>,
) -> Result<Json<Preference>, ApiError> {
    let mut db = authorized(&state, &actor, &headers).await?;
    let Json(input) = input.map_err(|_| invalid(&headers))?;
    let readers = document::chat_readers(&mut db, &actor, document).await?;
    if let Some(room) = input.room_id {
        let agent = native_preferences::conversation_agent(&mut db, room, actor.user.id)
            .await?
            .ok_or_else(|| ApiError::new(StatusCode::FORBIDDEN, "Conversation access denied."))?;
        if !readers.contains(&agent) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "The conversation agent cannot read this document.",
            ));
        }
    }
    sqlx::query(
        "INSERT INTO public.chat_document_conversations (user_id,document_id,room_id)
         VALUES ($1,$2,$3) ON CONFLICT (document_id,user_id) DO UPDATE SET room_id=excluded.room_id",
    ).bind(actor.user.id).bind(document).bind(input.room_id).execute(&mut *db).await?;
    db.commit().await?;
    Ok(Json(input))
}
