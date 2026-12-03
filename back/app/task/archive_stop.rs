//! Revoke a Task claim and close its unfinished attempt before archival.

use galaris_database::{Error, PgConnection, PgRow, Row, query, query_scalar};
use serde_json::Value;

use crate::{
    archive_transport::{self, Transport},
    standalone_execution::WORKER,
    timing,
};

pub(super) const STATE: &str = "task.status::text AS phase,
    task.lease_token::text AS lease, task.lease_owner, task.lifecycle_timing, task.data,
    task.parent_id::text AS parent_id";

pub(super) struct Target {
    pub id: String,
    pub active: bool,
    pub retention: bool,
    pub phase: String,
    pub lease: Option<String>,
    pub lease_owner: Option<String>,
    pub timing: Option<Value>,
    pub data: Option<Value>,
    pub parent: Option<String>,
}

impl Target {
    pub fn from_row(row: &PgRow) -> Result<Self, Error> {
        let phase: String = row.try_get("phase")?;
        let data: Option<Value> = row.try_get("data")?;
        Ok(Self {
            id: row.try_get("id")?,
            active: !matches!(phase.as_str(), "SUCCESS" | "ERROR"),
            retention: data
                .as_ref()
                .and_then(|value| value["retention_reasons"].as_array())
                .is_some_and(|reasons| !reasons.is_empty()),
            phase,
            lease: row.try_get("lease")?,
            lease_owner: row.try_get("lease_owner")?,
            timing: row.try_get("lifecycle_timing")?,
            data,
            parent: row.try_get("parent_id")?,
        })
    }

    pub fn needs_stop(&self) -> bool {
        self.active || self.lease.is_some() || self.retention
    }
}

/// A tool-free standalone claim can be stopped synchronously before admission
/// or after settlement. In-flight work needs its actual owner's close receipt.
pub(super) async fn stop_transport(
    db: &mut PgConnection,
    task: &Target,
) -> Result<Transport, Error> {
    let checkpoint = task
        .data
        .as_ref()
        .and_then(|data| data.get("_agent_run_checkpoint"));
    if checkpoint.is_some_and(|value| value.is_object()) {
        // A managed actor can remain live independently of a Task lease.
        return Ok(Transport::Unsupported);
    }
    let Some(lease) = task.lease.as_deref() else {
        if task.lease_owner.is_some() {
            return Ok(Transport::Unsupported);
        }
        let closed: bool = query_scalar(
            "SELECT NOT EXISTS(SELECT 1 FROM public.llm_calls
                WHERE task_id=$1::text::uuid AND deleted_at IS NULL AND status='running')",
        )
        .bind(&task.id)
        .fetch_one(db)
        .await?;
        return Ok(if closed {
            Transport::Closed
        } else {
            Transport::Unsupported
        });
    };
    if task.lease_owner.as_deref() != Some(WORKER) {
        return Ok(Transport::Unsupported);
    }
    if crate::native_cancel::owns_pending(db, &task.id, lease).await? {
        return Ok(Transport::Unsupported);
    }
    archive_transport::inspect(db, &task.id, lease).await
}

pub(super) async fn stop(
    db: &mut PgConnection,
    task: &Target,
    actor: i32,
    reason: &str,
) -> Result<(), Error> {
    let phase = if task.active { "ERROR" } else { &task.phase };
    let now: String = query_scalar(
        "SELECT to_char(transaction_timestamp() AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')",
    )
    .fetch_one(&mut *db)
    .await?;
    let now = now
        .parse()
        .map_err(|_| Error::Protocol("Invalid Task archival clock".into()))?;
    let duration = timing::transition(task.timing.clone(), phase, false, false, false, None, now);
    if let Some(lease) = task.lease.as_deref() {
        query(
            "UPDATE public.task_attempts SET status='CANCELLED', finished_at=transaction_timestamp(),
                    retryable=false,error=$3,
                    data=(CASE WHEN jsonb_typeof(data)='object' THEN data ELSE '{}'::jsonb END)
                        || jsonb_build_object('force_terminated',true)
              WHERE task_id=$1::text::uuid AND lease_token=$2::text::uuid AND finished_at IS NULL",
        ).bind(&task.id).bind(lease).bind(reason).execute(&mut *db).await?;
    }
    query(
        "UPDATE public.tasks AS task SET status=$2::text::public.taskstatus,
                lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL,cancel_requested=false,next_attempt_at=NULL,
                paused=false, data=nullif((CASE WHEN jsonb_typeof(data)='object' THEN data ELSE '{}'::jsonb END)
                    - 'pause_reasons','{}'::jsonb),
                last_error=CASE WHEN $3 THEN $4 ELSE last_error END,
                feedback=CASE WHEN $3 THEN $4 ELSE feedback END,
                lifecycle_timing=coalesce($5::text::jsonb,lifecycle_timing),
                revision=revision+1,updated_at=transaction_timestamp(),updated_by=$6
          WHERE id=$1::text::uuid AND deleted_at IS NULL
            AND ($3 OR task.lease_token IS NOT NULL OR task.lease_owner IS NOT NULL OR task.lease_expires_at IS NOT NULL
                 OR task.cancel_requested OR task.next_attempt_at IS NOT NULL OR task.paused OR task.data ? 'pause_reasons'
                 OR task.updated_by IS DISTINCT FROM $6)",
    ).bind(&task.id).bind(phase).bind(task.active).bind(reason)
    .bind(duration.map(|value| value.to_string())).bind(actor).execute(db).await?;
    Ok(())
}
