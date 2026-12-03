//! Chat presentation portraits, scoped to the viewer's live dialogue grants.

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_agent::browse::{Portrait, dialogue_portrait};
use galaris_chat::standalone_room_read::READ_PRIVILEGES;
use galaris_database::PgPool;
use galaris_http::{ApplicationReads, reject_method, secure_routes};
use serde_json::json;

pub fn router(reader: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/chat/agents/{agent_id}/avatar",
                get(portrait).head(reject_method).fallback(reject_method),
            )
            .with_state(ApplicationReads::new(reader)),
    )
}

async fn portrait(
    State(api): State<ApplicationReads>,
    Path(raw): Path<String>,
    headers: HeaderMap,
) -> Response {
    api.authorized_response(&headers, READ_PRIVILEGES, move |db, caller| {
        Box::pin(async move {
            let portrait = match raw.trim().parse::<i64>() {
                Ok(id) => dialogue_portrait(db, caller.identity.user_id, &caller.codes, id).await?,
                Err(_) => Portrait::AgentNotFound,
            };
            Ok(match portrait {
                Portrait::Present { bytes, media_type } => (
                    [
                        (header::CONTENT_TYPE, HeaderValue::from_static(media_type)),
                        (
                            header::CACHE_CONTROL,
                            HeaderValue::from_static("private, max-age=86400"),
                        ),
                    ],
                    bytes,
                )
                    .into_response(),
                Portrait::AvatarNotFound => (
                    StatusCode::NOT_FOUND,
                    Json(json!({"detail": "Resource not found."})),
                )
                    .into_response(),
                Portrait::AgentNotFound => {
                    let detail = caller
                        .message(db, "authorize_api.errors.assertion_denied")
                        .await?;
                    (StatusCode::FORBIDDEN, Json(json!({"detail": detail}))).into_response()
                }
            })
        })
    })
    .await
}
