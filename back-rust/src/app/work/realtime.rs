use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::core::{
    authorize,
    user::Actor,
    websocket::{EventPolicy, RoomPolicy},
};

const ACCESS: &[&str] = &["WORK_ACCESS", "WORK_EDIT"];
pub(crate) const ROOM: RoomPolicy = RoomPolicy {
    // The existing browser uses this room name after the database rename.
    kind: "TaskRunRoom",
    subject: "agent_run",
    privileges: ACCESS,
    allow: access,
    displayed_only: false,
    joined_only: true,
    joined_actions: &[],
};
pub(crate) const EVENTS: EventPolicy = EventPolicy {
    subject: "task",
    privileges: ACCESS,
    allow: event,
    explicit_subscription: &[],
};

fn access<'a>(
    pool: &'a PgPool,
    actor: &'a Actor,
    resource: &'a str,
) -> BoxFuture<'a, Result<bool, sqlx::Error>> {
    Box::pin(async move {
        let Ok(id) = Uuid::parse_str(resource) else {
            return Ok(false);
        };
        let global = authorize::check_any(pool, actor, &["AGENT_MANAGE_ALL"]).await?;
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.work w
             JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
             WHERE w.id=$1 AND ($2 OR a.user_id=$3))",
        )
        .bind(id)
        .bind(global)
        .bind(actor.user.id)
        .fetch_one(pool)
        .await
    })
}

fn event<'a>(
    pool: &'a PgPool,
    actor: &'a Actor,
    action: &'a str,
    _resource: Option<&'a str>,
    data: &'a Value,
) -> BoxFuture<'a, Result<Option<Value>, sqlx::Error>> {
    Box::pin(async move {
        if action == "cleanup" && data.as_object().is_some_and(serde_json::Map::is_empty) {
            return Ok(Some(json!({})));
        }
        let Some(id) = data.get("id").and_then(Value::as_str) else {
            return Ok(None);
        };
        Ok(access(pool, actor, id).await?.then(|| data.clone()))
    })
}
