use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::native_read::{self, Scope};
use crate::core::{
    authorize,
    user::Actor,
    websocket::{EventPolicy, RoomPolicy},
};

const ACCESS: &[&str] = &["WORK_ACCESS", "WORK_EDIT"];
pub(crate) const ROOM: RoomPolicy = RoomPolicy {
    kind: "WorkRunRoom",
    subject: "agent_run",
    privileges: ACCESS,
    allow: access,
    displayed_only: false,
    joined_only: true,
    joined_actions: &[],
};
pub(crate) const EVENTS: EventPolicy = EventPolicy {
    subject: "work",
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
             WHERE w.id=$1 AND w.deleted_at IS NULL AND ($2 OR a.user_id=$3))",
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
        if !matches!(action, "create" | "update" | "restore" | "delete") {
            return Ok(None);
        }
        let Some(id) = data["id"].as_str().and_then(|id| Uuid::parse_str(id).ok()) else {
            return Ok(None);
        };
        // A notification identifies the row, never the payload a browser may
        // read. Recheck grants and project the same snapshot as GET /work/{id}.
        let mut tx = pool.begin().await?;
        let user = actor.user.id;
        if !authorize::lock_any(&mut tx, user, actor.role_id, ACCESS).await? {
            return Ok(None);
        }
        let global = authorize::lock_any(&mut tx, user, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
        let payload = if action == "delete" {
            // A delayed delete must not hide a Work restored in the meantime.
            let deleted: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM public.work w
                 JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
                 WHERE w.id=$1 AND w.deleted_at IS NOT NULL AND ($2 OR a.user_id=$3))",
            )
            .bind(id)
            .bind(global)
            .bind(user)
            .fetch_one(&mut *tx)
            .await?;
            deleted.then(|| json!({"id":id}))
        } else {
            native_read::by_id(&mut tx, Scope { user, global }, id).await?
        };
        tx.commit().await?;
        Ok(payload)
    })
}
