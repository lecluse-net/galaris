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
        .route(
            "/api/project/{action}",
            post(call).layer(axum::extract::DefaultBodyLimit::disable()),
        )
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
    let stale = (payload.get("description").is_some() || action == "comment")
        && headers
            .get("x-editorial-profile-version")
            .and_then(|v| v.to_str().ok())
            != Some("1");
    // An ordinary read checks all grants in its single snapshot. Reject an
    // unauthorized writer before it can contend for the graph lock, and
    // keep the same access error ahead of any payload or profile error.
    let access_error = if is_read(&action) && payload.is_object() && !stale {
        Some(authorize::missing_privileges(&headers, ACCESS))
    } else {
        authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
        if stale {
            return Err(conflict());
        }
        None
    };
    let caller = Caller {
        access_error,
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
