use futures_util::future::BoxFuture;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::core::{
    authorize,
    user::Actor,
    websocket::{EventPolicy, RoomPolicy},
};

const ACCESS: &[&str] = &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"];
pub(crate) const ROOM: RoomPolicy = RoomPolicy {
    kind: "DocumentRoom",
    subject: "document",
    privileges: ACCESS,
    allow: access,
    displayed_only: false,
    joined_only: false,
    joined_actions: &[],
};
pub(crate) const EVENTS: EventPolicy = EventPolicy {
    subject: "document",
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
        let Ok(document) = Uuid::parse_str(resource) else {
            return Ok(false);
        };
        let grants = authorize::granted_codes_in(pool, actor, &["AGENT_MANAGE_ALL", "PROCESS_ADMIN"]).await?;
        sqlx::query_scalar(concat!(
            include_str!("access.sql"), " SELECT EXISTS(SELECT FROM access WHERE allowed)"
        )).bind(document).bind(actor.user.id).bind(None::<i32>).bind(grants.contains("PROCESS_ADMIN"))
            .bind(grants.contains("AGENT_MANAGE_ALL")).bind(true).fetch_one(pool).await
    })
}

fn event<'a>(
    pool: &'a PgPool,
    actor: &'a Actor,
    action: &'a str,
    resource: Option<&'a str>,
    data: &'a Value,
) -> BoxFuture<'a, Result<Option<Value>, sqlx::Error>> {
    Box::pin(async move {
        let allowed = match action {
            "classification" => {
                resource.is_none()
                    && data.get("user_id").and_then(Value::as_i64) == Some(actor.user.id.into())
            }
            "invalidate" => data.as_object().is_some_and(serde_json::Map::is_empty),
            _ => match data.get("id").and_then(Value::as_str) {
                // The websocket dispatcher checks ROOM.allow for this exact
                // actor/resource before invoking the event policy.
                Some(id) => match resource {
                    Some(authorized) => authorized == id,
                    None => access(pool, actor, id).await?,
                },
                _ => false,
            },
        };
        Ok(allowed.then(|| {
            let mut public = data.clone();
            if let Some(fields) = public.as_object_mut() {
                fields.remove(super::events::LIFECYCLE);
            }
            public
        }))
    })
}

/// Use only the shared public fields from the response read under lock.
/// Never put document content, metadata or actor-specific rights on the bus.
pub(super) async fn publish_public(db: &mut sqlx::PgConnection, row: &Value) -> Result<(), sqlx::Error> {
    let notice = serde_json::json!({
        "id":row["id"], "node_kind":"document",
        "owner_agent_id":row["owner_agent_id"], "owner_user_id":row["owner_user_id"],
        "revision":row["revision"], "lock_version":row["lock_version"], "media_type":row["media_type"],
        "content_profile":row["content_profile"], "content_profile_version":row["content_profile_version"]
    });
    crate::core::websocket::notify(db, crate::app::document::events::UPDATED, None, notice).await
}

pub(super) async fn publish_update(db: &mut sqlx::PgConnection, id: Uuid) -> Result<(), sqlx::Error> {
    let notice: Value = sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'id',id,'node_kind','document','owner_agent_id',owner_agent_id,'owner_user_id',owner_user_id,
            'revision',revision,'lock_version',lock_version,'media_type',media_type,
            'content_profile',CASE WHEN deletion_protected THEN 'rich-text' ELSE 'document' END,
            'content_profile_version',content_profile_version)
         FROM public.documents WHERE id=$1 AND deleted_at IS NULL"
    ).bind(id).fetch_one(&mut *db).await?;
    crate::core::websocket::notify(db, crate::app::document::events::UPDATED, None, notice).await
}
