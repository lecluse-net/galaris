//! Commit-gated invalidation scoped to the owning agent of private Memory.

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};

use crate::core::{
    authorize,
    user::Actor,
    websocket::{self, EventPolicy},
};

use super::privileges::READ;

const ACTION: &str = "invalidate";

pub(crate) const EVENTS: EventPolicy = EventPolicy {
    subject: "memory",
    privileges: READ,
    allow: event,
    explicit_subscription: &[ACTION],
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Invalidation {
    agent_id: i32,
}

pub(super) async fn invalidate_agent(db: &mut PgConnection, agent_id: i32) -> Result<(), sqlx::Error> {
    websocket::notify(db, "memory.invalidate", None, json!({"agent_id": agent_id})).await
}

fn event<'a>(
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
        let Ok(Invalidation { agent_id }) = Invalidation::deserialize(data) else {
            return Ok(None);
        };
        let mut tx = pool
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .await?;
        if !authorize::check_any_in(&mut *tx, actor, READ).await? {
            return Ok(None);
        }
        let global = authorize::check_any_in(&mut *tx, actor, &["AGENT_MANAGE_ALL"]).await?;
        // The Contact may already be gone. Resolve the same live agent scope
        // as a Memory read, without exposing the internal agent reference.
        let visible: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.agents
             WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3))",
        )
        .bind(agent_id)
        .bind(actor.user.id)
        .bind(global)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(visible.then(|| json!({})))
    })
}
