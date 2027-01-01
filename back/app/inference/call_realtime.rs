//! Re-read the authorized call list without relaying journal details.

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::call_read::{ACCESS, archived_notice, call_access, visible_notice};
use crate::core::{
    user::Actor,
    websocket::{self, EventPolicy},
};

const INVALIDATE: &str = "llm_call.invalidate";
const ACTION: &str = "invalidate";

pub(crate) const EVENTS: EventPolicy = EventPolicy {
    subject: "llm_call",
    privileges: ACCESS,
    allow: event,
    explicit_subscription: &[ACTION],
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Invalidation {
    id: Uuid,
}

/// Enqueue only on the journal's write transaction. PostgreSQL discards the
/// notice on rollback; the recipient's authority is not decided by the writer.
pub(super) async fn notify_llm_call(db: &mut PgConnection, id: Uuid) -> Result<(), sqlx::Error> {
    websocket::notify(db, INVALIDATE, None, json!({"id": id})).await
}

fn event<'a>(
    pool: &'a PgPool,
    actor: &'a Actor,
    action: &'a str,
    room: Option<&'a str>,
    data: &'a Value,
) -> BoxFuture<'a, Result<Option<Value>, sqlx::Error>> {
    Box::pin(async move {
        if !matches!(action, ACTION | "delete") || room.is_some() {
            return Ok(None);
        }
        let Ok(Invalidation { id }) = Invalidation::deserialize(data) else {
            return Ok(None);
        };
        let mut tx = pool
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .await?;
        // Check the privilege and the current resource scope in the same
        // snapshot, independently of the transport's earlier eligibility check.
        let (authorized, global) = call_access(&mut tx, actor).await?;
        if !authorized {
            return Ok(None);
        }
        let owner = (!global).then_some(actor.user.id);
        if action == "delete" {
            let removed = archived_notice(&mut tx, owner, id).await?;
            tx.commit().await?;
            return Ok(removed.then(|| json!({"id":id})));
        }
        let visible = visible_notice(&mut tx, owner, id).await?;
        tx.commit().await?;
        Ok(visible.then(|| json!({})))
    })
}
