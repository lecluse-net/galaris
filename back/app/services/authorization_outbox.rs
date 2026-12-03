//! Committed outbox leases for authorization notifications and wakeups.

use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use serde::Deserialize;
use serde_json::{Value, json};

const CLAIM_NOTIFICATION: &str = "
    WITH next AS (
        SELECT id FROM public.service_action_authorizations
        WHERE status = 'pending' AND (expires_at IS NULL OR expires_at > clock_timestamp())
          AND notification_due_at <= least($1::text::timestamptz, clock_timestamp())
        ORDER BY created_at, id LIMIT 1 FOR NO KEY UPDATE SKIP LOCKED
    )
    UPDATE public.service_action_authorizations a
    SET notification_due_at = greatest(clock_timestamp(), a.notification_due_at) + interval '60 seconds'
    FROM next WHERE a.id = next.id
    RETURNING a.id::text, a.notification_due_at::text AS lease, a.agent_id, a.context_key";

const CLAIM_WAKE: &str = "
    WITH next AS (
        SELECT id FROM public.service_action_authorizations
        WHERE wake_due_at <= least($1::text::timestamptz, clock_timestamp())
        ORDER BY wake_due_at, id LIMIT 1 FOR NO KEY UPDATE SKIP LOCKED
    )
    UPDATE public.service_action_authorizations a
    SET wake_due_at = greatest(clock_timestamp(), a.wake_due_at) + interval '60 seconds'
    FROM next WHERE a.id = next.id
    RETURNING a.id::text, a.wake_due_at::text AS lease, a.agent_id, a.context_key";

const NOTIFICATION_OWNER: &str = "id = $1::text::uuid AND status = 'pending'
    AND notification_due_at = $2::text::timestamptz AND notification_due_at > clock_timestamp()
    AND (expires_at IS NULL OR expires_at > clock_timestamp())";

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum Work {
    NextNotification {
        now: String,
    },
    NextWake {
        now: String,
    },
    NotificationCurrent {
        id: String,
        lease: String,
    },
    FinishNotification {
        id: String,
        lease: String,
        result: NotificationResult,
    },
    FinishWake {
        id: String,
        lease: String,
        acknowledged: bool,
    },
}

#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum NotificationResult {
    Attached { interaction: String },
    Failed,
    Invalidated,
}

async fn next(
    tx: &mut Transaction<'_, Postgres>,
    statement: &str,
    now: String,
) -> Result<Value, Error> {
    let row = query(statement).bind(now).fetch_optional(&mut **tx).await?;
    let job = row.map(|row| -> Result<Value, Error> {
        Ok(json!({
            "id":row.try_get::<&str, _>("id")?, "lease":row.try_get::<&str, _>("lease")?,
            "agent":row.try_get::<i32, _>("agent_id")?, "context":row.try_get::<&str, _>("context_key")?,
        }))
    }).transpose()?;
    Ok(json!({"kind":"outbox_job","job":job}))
}

pub(super) async fn execute(
    tx: &mut Transaction<'_, Postgres>,
    work: Work,
) -> Result<Value, Error> {
    let changed = match work {
        Work::NextNotification { now } => return next(tx, CLAIM_NOTIFICATION, now).await,
        Work::NextWake { now } => return next(tx, CLAIM_WAKE, now).await,
        Work::NotificationCurrent { id, lease } => {
            let statement = format!("SELECT EXISTS(SELECT 1 FROM public.service_action_authorizations WHERE {NOTIFICATION_OWNER})");
            query_scalar(&statement).bind(id).bind(lease).fetch_one(&mut **tx).await?
        }
        Work::FinishNotification { id, lease, result } => {
            let assignment = match &result {
                NotificationResult::Attached { .. } => "interaction_id = $3::text::uuid, notification_due_at = NULL, notification_failed_at = NULL",
                NotificationResult::Failed => "notification_failed_at = clock_timestamp()",
                NotificationResult::Invalidated => "status = 'invalidated', encrypted_arguments = NULL,
                    finished_at = clock_timestamp(), wake_due_at = clock_timestamp(), notification_due_at = NULL",
            };
            let statement = format!("UPDATE public.service_action_authorizations SET {assignment} WHERE {NOTIFICATION_OWNER}");
            let query = query(&statement).bind(id).bind(lease);
            let query = if let NotificationResult::Attached { interaction } = result {
                query.bind(interaction)
            } else { query };
            query.execute(&mut **tx).await?.rows_affected() != 0
        }
        Work::FinishWake { id, lease, acknowledged } => {
            query(
                "UPDATE public.service_action_authorizations
                 SET wake_due_at = CASE WHEN $3 THEN NULL ELSE clock_timestamp() + interval '5 seconds' END
                 WHERE id = $1::text::uuid AND wake_due_at = $2::text::timestamptz
                   AND wake_due_at > clock_timestamp()",
            ).bind(id).bind(lease).bind(acknowledged).execute(&mut **tx).await?.rows_affected() != 0
        }
    };
    Ok(json!({"kind":"outbox_ack","changed":changed}))
}
