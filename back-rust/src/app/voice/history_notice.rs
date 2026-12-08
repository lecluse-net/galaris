//! Project Voice monitoring notices only for the current agent supervisor.

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::core::{
    authorize,
    user::Actor,
    websocket::{self, EventPolicy},
};

pub(super) const ACCESS: &[&str] = &["VOICE_HISTORY_ACCESS", "VOICE_HISTORY_CONTROL"];
const ACTION: &str = "update";
pub(crate) const EVENTS: EventPolicy = EventPolicy {
    subject: "voice_conversation",
    privileges: ACCESS,
    allow: project,
    explicit_subscription: &[ACTION],
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Updated {
    id: Uuid,
}

/// Use the same transaction as the state transition. The client re-reads
/// Voice history; it never receives the original input, errors, or transcript.
pub(super) async fn notify_update(db: &mut PgConnection, id: Uuid) -> Result<(), sqlx::Error> {
    websocket::notify(db, "voice_conversation.update", None, json!({"id": id})).await
}

fn project<'a>(
    pool: &'a PgPool,
    actor: &'a Actor,
    action: &'a str,
    room: Option<&'a str>,
    data: &'a Value,
) -> BoxFuture<'a, Result<Option<Value>, sqlx::Error>> {
    Box::pin(async move {
        if action != ACTION || room.is_some() {
            return Ok(None);
        }
        let Ok(Updated { id }) = Updated::deserialize(data) else {
            return Ok(None);
        };
        let mut tx = pool
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .await?;
        if !authorize::check_any_in(&mut *tx, actor, ACCESS).await? {
            return Ok(None);
        }
        let global = authorize::check_any_in(&mut *tx, actor, &["AGENT_MANAGE_ALL"]).await?;
        let status: Option<String> = sqlx::query_scalar(
            "SELECT s.status FROM public.voice_sessions s
             JOIN public.messenger_rooms r ON r.id=s.messenger_room_id
             JOIN public.connections c ON c.id=r.connection_id
             JOIN public.agents a ON a.id=c.agent_id
             WHERE s.id=$1 AND s.deleted_at IS NULL
               AND ($2 OR (a.user_id=$3 AND a.deleted_at IS NULL))
               AND s.status IN ('ACTIVE','COMPLETED','CANCELLED','ERROR')",
        )
        .bind(id)
        .bind(global)
        .bind(actor.user.id)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(status.map(|status| json!({"id": id, "status": status})))
    })
}
