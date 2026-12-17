use super::*;
use crate::core::user::Actor;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::HeaderMap,
    routing::post,
};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/project/{action}", post(call))
        .merge(super::relay::routes())
        .merge(super::attachments::routes())
}

async fn call(
    State(state): State<AppState>,
    context: events::Context,
    actor: Actor,
    headers: HeaderMap,
    Path(action): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    if (payload.get("description").is_some() || action == "comment")
        && headers
            .get("x-editorial-profile-version")
            .and_then(|v| v.to_str().ok())
            != Some("1")
    {
        return Err(conflict());
    }
    let caller = Caller {
        user: Some(actor.user.id),
        role: actor.role_id,
        ..Default::default()
    };
    execute(&state, caller, &action, payload, context).await.map(Json)
}

pub(crate) const EVENTS: websocket::EventPolicy = websocket::EventPolicy {
    subject: "project",
    privileges: ACCESS,
    explicit_subscription: &[],
    allow: |_, _, action, resource, data| {
        Box::pin(async move {
            Ok(
                (action == "invalidate" && resource.is_none() && data == &json!({}))
                    .then(|| json!({})),
            )
        })
    },
};
