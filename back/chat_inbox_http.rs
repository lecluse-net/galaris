//! Standalone endpoint for the browser's personal Chat inbox indicators.

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, HeaderValue, header},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_chat::standalone_room_read::READ_PRIVILEGES;
use galaris_database::PgPool;
use galaris_http::{ApplicationReads, reject_method, secure_routes};
use galaris_messenger::standalone_room_read::inbox;

pub fn router(reader: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/chat/inbox",
                get(read).head(reject_method).fallback(reject_method),
            )
            .with_state(ApplicationReads::new(reader)),
    )
}

async fn read(State(api): State<ApplicationReads>, headers: HeaderMap) -> Response {
    let mut response = api
        .authorized_response(&headers, READ_PRIVILEGES, |db, caller| {
            Box::pin(async move {
                let summary = inbox::read(db, caller.identity.user_id, &caller.codes).await?;
                Ok(Json(summary).into_response())
            })
        })
        .await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}
