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
        let global = authorize::check_any(pool, actor, &["AGENT_MANAGE_ALL"]).await?;
        let process_admin = authorize::check_any(pool, actor, &["PROCESS_ADMIN"]).await?;
        // Compute live grants, including inherited teams. The effective-access
        // projection is repaired independently and is not a revocation oracle.
        sqlx::query_scalar(
            "WITH doc AS (
                SELECT d.*, c.global_access, c.group_access,
                  (d.document_format='process'
                    AND NOT EXISTS (SELECT FROM public.agents a WHERE a.id=d.owner_agent_id AND a.deleted_at IS NULL)
                    AND NOT EXISTS (SELECT FROM public.users u WHERE u.id=d.owner_user_id AND u.is_active)
                  ) AS orphan_process
                FROM public.documents d JOIN public.share_configs c ON c.id=d.share_id
                WHERE d.id=$1 AND d.deleted_at IS NULL AND c.deleted_at IS NULL AND c.resource_kind='document'
             ), scope AS (
                 SELECT id FROM public.agents WHERE user_id=$2 AND deleted_at IS NULL
             ), teams AS (
                 SELECT t.id FROM doc d CROSS JOIN public.agent_groups t
                 WHERE t.deleted_at IS NULL AND (
                    EXISTS (SELECT FROM public.share_grants g WHERE g.share_id=d.share_id AND g.team_id=t.id)
                    OR (d.group_access>0 AND (
                         EXISTS (SELECT FROM public.team_users u WHERE u.team_id=t.id AND u.user_id=d.owner_user_id)
                         OR EXISTS (SELECT FROM public.agent_teams a WHERE a.team_id=t.id AND a.agent_id=d.owner_agent_id)
                    ))
                 )
             )
             SELECT EXISTS (SELECT FROM doc d WHERE
               (d.orphan_process AND $4)
               OR (NOT d.orphan_process AND (
                   d.owner_user_id=$2 OR d.global_access>0
                   OR EXISTS (SELECT FROM public.share_grants g WHERE g.share_id=d.share_id AND g.user_id=$2)
                   OR EXISTS (SELECT FROM teams t JOIN public.team_users u ON u.team_id=t.id WHERE u.user_id=$2)
                   OR ($3 AND (d.owner_agent_id IS NOT NULL OR d.group_access>0
                       OR EXISTS (SELECT FROM public.share_grants g WHERE g.share_id=d.share_id
                             AND (g.agent_id IS NOT NULL OR g.team_id IS NOT NULL))))
                   OR d.owner_agent_id IN (SELECT id FROM scope)
                   OR EXISTS (SELECT FROM public.share_grants g JOIN scope a ON a.id=g.agent_id WHERE g.share_id=d.share_id)
                   OR EXISTS (SELECT FROM teams t JOIN public.agent_teams m ON m.team_id=t.id JOIN scope a ON a.id=m.agent_id)
               )))",
        ).bind(document).bind(actor.user.id).bind(global).bind(process_admin).fetch_one(pool).await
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
                Some(id) if resource.is_none_or(|resource| resource == id) => {
                    access(pool, actor, id).await?
                }
                _ => false,
            },
        };
        Ok(allowed.then(|| data.clone()))
    })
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
    crate::core::websocket::notify(db, "document.update", None, notice).await
}
