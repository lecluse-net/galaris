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
        let scope = Scope { user: actor.user.id, global };
        let mut db = pool.acquire().await?;
        scope.contains(&mut db, id, false).await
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
        let Some(scope) = Scope::lock(&mut tx, user, actor.role_id, ACCESS).await? else {
            return Ok(None);
        };
        let payload = if action == "delete" {
            // A delayed delete must not hide a Work restored in the meantime.
            let deleted = scope.contains(&mut tx, id, true).await?;
            deleted.then(|| json!({"id":id}))
        } else {
            native_read::by_id(&mut tx, scope, id).await?
        };
        tx.commit().await?;
        Ok(payload)
    })
}
