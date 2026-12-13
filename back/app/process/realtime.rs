//! Committed Process invalidations with live access to the persisted run.

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::core::{
    authorize,
    user::Actor,
    websocket::{self, EventPolicy},
};

use super::run_access::visible_run_query;

const ACCESS: &[&str] = &["PROCESS_READ", "PROCESS_ADMIN"];

pub(crate) const EVENTS: EventPolicy = EventPolicy {
    subject: "process_run",
    privileges: ACCESS,
    allow: event,
    explicit_subscription: &[],
};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Status {
    Waiting,
    Unknown,
    Cancelling,
    Queued,
    Running,
    Success,
    Error,
    Cancelled,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    id: Uuid,
    status: Status,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Removed {
    id: Uuid,
    launcher_agent_id: i32,
}

pub(super) async fn waiting(db: &mut PgConnection, id: Uuid) -> Result<(), sqlx::Error> {
    notify(db, "process_run.create", id, Status::Waiting).await
}

pub(super) async fn created(db: &mut PgConnection, id: Uuid) -> Result<(), sqlx::Error> {
    notify(db, "process_run.create", id, Status::Queued).await
}

pub(super) async fn updated(
    db: &mut PgConnection,
    id: Uuid,
    status: Status,
) -> Result<(), sqlx::Error> {
    notify(db, "process_run.update", id, status).await
}

async fn notify(
    db: &mut PgConnection,
    event: &str,
    id: Uuid,
    status: Status,
) -> Result<(), sqlx::Error> {
    websocket::notify(db, event, None, json!({"id": id, "status": status})).await
}

fn event<'a>(
    pool: &'a PgPool,
    actor: &'a Actor,
    action: &'a str,
    room: Option<&'a str>,
    data: &'a Value,
) -> BoxFuture<'a, Result<Option<Value>, sqlx::Error>> {
    Box::pin(async move {
        if room.is_some() || !matches!(action, "create" | "update" | "delete") {
            return Ok(None);
        }
        let mut tx = pool
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .await?;
        // Confirm the privilege and the current ACL in the same snapshot.
        // The socket's earlier eligibility check is not sufficient.
        if !authorize::check_any_in(&mut *tx, actor, ACCESS).await? {
            return Ok(None);
        }
        let global = authorize::check_any_in(&mut *tx, actor, &["AGENT_MANAGE_ALL"]).await?;
        if action == "delete" {
            let Ok(Removed {
                id,
                launcher_agent_id,
            }) = Removed::deserialize(data)
            else {
                return Ok(None);
            };
            let allowed:bool=sqlx::query_scalar("SELECT NOT EXISTS(SELECT FROM public.process_runs WHERE id=$1)
               AND EXISTS(SELECT FROM public.agents WHERE id=$2 AND deleted_at IS NULL AND (user_id=$3 OR $4))")
               .bind(id).bind(launcher_agent_id).bind(actor.user.id).bind(global).fetch_one(&mut *tx).await?;
            tx.commit().await?;
            return Ok(allowed.then(|| json!({"id":id,"launcher_agent_id":launcher_agent_id})));
        }
        let Ok(Change { id, status }) = Change::deserialize(data) else {
            return Ok(None);
        };
        let admin = authorize::check_any_in(&mut *tx, actor, &["PROCESS_ADMIN"]).await?;
        let permitted = sqlx::query_scalar::<_, bool>(&visible_run_query("TRUE", ""))
            .bind(id)
            .bind(actor.user.id)
            .bind(global)
            .bind(None::<i32>)
            .bind(admin)
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or(false);
        tx.commit().await?;
        Ok(permitted.then(|| json!({"id": id, "status": status})))
    })
}
