use super::*;
use crate::app::chat::context;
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

// Both task spellings refer to the same conversation preference.
fn canonical_uri(uri: String) -> String {
    match uri.strip_prefix("galaris://project_task/") {
        Some(id) => format!("galaris://task/{id}"),
        None => uri,
    }
}

// Preserve existing Document preferences and their foreign key.
fn key(uri: &str) -> (Option<Uuid>, Option<&str>) {
    match uri.strip_prefix("document://").unwrap_or(uri).parse() {
        Ok(id) => (Some(id), None),
        Err(_) => (None, Some(uri)),
    }
}

async fn read(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(uri): Path<String>,
) -> Result<Json<Preference>, ApiError> {
    let mut db = authorized(&state, &actor, &headers).await?;
    let uri = canonical_uri(uri);
    let (document, object) = key(&uri);
    let readers = context::readers(&mut db, &actor, object, document).await?.ok_or_else(|| invalid(&headers))?;
    let legacy = uri.strip_prefix("galaris://task/").map(|id| format!("galaris://project_task/{id}"));
    let stored = sqlx::query_scalar::<_,Option<Uuid>>(
        "SELECT room_id FROM public.chat_document_conversations WHERE user_id=$1 AND (document_id=$2 OR object_uri=$3 OR object_uri=$4)
         ORDER BY (object_uri=$3) DESC LIMIT 1",
    ).bind(actor.user.id).bind(document).bind(object).bind(legacy).fetch_optional(&mut *db).await?.flatten();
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
    Path(uri): Path<String>,
    input: Result<Json<Preference>, JsonRejection>,
) -> Result<Json<Preference>, ApiError> {
    let mut db = authorized(&state, &actor, &headers).await?;
    let Json(input) = input.map_err(|_| invalid(&headers))?;
    let uri = canonical_uri(uri);
    let (document, object) = key(&uri);
    let readers = context::readers(&mut db, &actor, object, document).await?.ok_or_else(|| invalid(&headers))?;
    if let Some(room) = input.room_id {
        let agent = native_preferences::conversation_agent(&mut db, room, actor.user.id)
            .await?
            .ok_or_else(|| ApiError::new(StatusCode::FORBIDDEN, "Conversation access denied."))?;
        if !readers.contains(&agent) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Conversation access denied.",
            ));
        }
    }
    let column = if document.is_some() { "document_id" } else { "object_uri" };
    sqlx::query(&format!(
        "INSERT INTO public.chat_document_conversations (user_id,document_id,object_uri,room_id)
         VALUES ($1,$2,$3,$4) ON CONFLICT ({column},user_id) DO UPDATE SET room_id=excluded.room_id"
    )).bind(actor.user.id).bind(document).bind(object).bind(input.room_id).execute(&mut *db).await?;
    db.commit().await?;
    Ok(Json(input))
}
