use super::*;
use crate::app::chat::preferences::Conversation;
use axum::routing::get;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/chat/objects/{uri}/conversation", get(read).put(write)).route(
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
    Path(uri): Path<String>,
) -> Result<Json<Preference>, ApiError> {
    let mut db = authorized(&state, &actor, &headers).await?;
    let conversation = Conversation::resolve(&mut db, &actor, uri)
        .await?
        .ok_or_else(|| invalid(&headers))?;
    let room_id = conversation.selected(&mut db).await?;
    db.commit().await?;
    Ok(Json(Preference { room_id }))
}

async fn write(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(uri): Path<String>,
    input: Result<Json<Preference>, JsonRejection>,
) -> Result<Json<Preference>, ApiError> {
    let mut db = authorized(&state, &actor, &headers).await?;
    let Json(input) = input.map_err(|_| invalid(&headers))?;
    let conversation = Conversation::resolve(&mut db, &actor, uri)
        .await?
        .ok_or_else(|| invalid(&headers))?;
    if !conversation.select(&mut db, input.room_id).await? {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Conversation access denied."));
    }
    db.commit().await?;
    Ok(Json(input))
}
