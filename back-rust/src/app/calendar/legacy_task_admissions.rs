use sqlx::PgConnection;
use uuid::Uuid;

use crate::core::dbadmin::DbAdminError;

#[derive(sqlx::FromRow)]
struct PendingReceipt {
    trigger_id: Uuid,
    calendar_id: i32,
    fingerprint: String,
    agent_id: i32,
}

impl PendingReceipt {
    fn historical_task_id(&self) -> Uuid {
        let submission = format!(
            "galaris:task:{}:calendar:{}:{}",
            self.agent_id, self.calendar_id, self.fingerprint,
        );
        Uuid::new_v5(&Uuid::NAMESPACE_URL, submission.as_bytes())
    }
}

pub(super) async fn recover(
    connection: &mut PgConnection,
) -> Result<Vec<(Uuid, Uuid)>, DbAdminError> {
    let restricted: bool =
        sqlx::query_scalar("SELECT row_security_active('public.process_runs'::regclass)")
            .fetch_one(&mut *connection)
            .await?;
    if restricted {
        return Err(DbAdminError::Message(
            "Calendar 0.3.1 upgrade cannot rule out conflicting Process runs under the current row security policy",
        ));
    }
    let mut admissions = Vec::new();
    let mut after = None;
    loop {
        // The Calendar migration holds both legacy relations locked. Lock the
        // connection rows too so an agent reassignment cannot invalidate the proof.
        let pending: Vec<PendingReceipt> = sqlx::query_as(
            "SELECT receipt.id AS trigger_id, receipt.calendar_id, receipt.fingerprint, owner.agent_id
             FROM public.calendar_triggers receipt
             JOIN public.calendar_feeds feed ON feed.id=receipt.calendar_id
             JOIN public.connections owner ON owner.id=feed.connection_id
             WHERE receipt.status IN ('pending','error')
               AND receipt.lease_token IS NULL AND receipt.lease_expires_at IS NULL
               AND receipt.process_run_id IS NULL
               AND receipt.fingerprint COLLATE \"C\" ~ '^[0-9a-f]{64}$'
               AND ($1::uuid IS NULL OR receipt.id > $1)
             ORDER BY receipt.id LIMIT 256 FOR SHARE OF owner",
        )
        .bind(after)
        .fetch_all(&mut *connection)
        .await?;
        let Some(last) = pending.last() else {
            return Ok(admissions);
        };
        after = Some(last.trigger_id);
        let mut triggers = Vec::with_capacity(pending.len());
        let mut tasks = Vec::with_capacity(pending.len());
        let mut agents = Vec::with_capacity(pending.len());
        for receipt in pending {
            tasks.push(receipt.historical_task_id());
            triggers.push(receipt.trigger_id);
            agents.push(receipt.agent_id);
        }
        let confirmed: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT receipt.id, task.id
             FROM unnest($1::uuid[], $2::uuid[], $3::integer[]) AS candidate(trigger_id,task_id,agent_id)
             JOIN public.calendar_triggers receipt ON receipt.id=candidate.trigger_id
             JOIN public.tasks task ON task.id=candidate.task_id AND task.agent_id=candidate.agent_id
             WHERE task.ai
               AND task.status IN ('SUCCESS','ERROR')
               AND task.lease_token IS NULL AND task.lease_owner IS NULL AND task.lease_expires_at IS NULL
               AND task.next_attempt_at IS NULL
               AND (receipt.task_id IS NULL OR receipt.task_id=task.id)
               AND task.data->>'calendar_trigger_id'=receipt.id::text
               AND task.data->>'calendar_id'=receipt.calendar_id::text
               AND task.data->>'trigger_kind'=receipt.trigger_kind
               AND task.data->'event'->>'uid'=receipt.event_uid
               AND NOT EXISTS (
                   SELECT FROM public.process_runs run
                   WHERE run.launcher_agent_id=candidate.agent_id
                     AND run.idempotency_key=format('calendar:%s:%s',receipt.calendar_id,receipt.fingerprint)
               )
             FOR SHARE OF task",
        )
        .bind(triggers)
        .bind(tasks)
        .bind(agents)
        .fetch_all(&mut *connection)
        .await?;
        admissions.extend(confirmed);
    }
}

pub(super) async fn record(
    connection: &mut PgConnection,
    admissions: &[(Uuid, Uuid)],
) -> Result<(), DbAdminError> {
    if admissions.is_empty() {
        return Ok(());
    }
    // Keep the original receipts and their status intact. The terminal Task
    // remains evidence of admission even if it is later deleted.
    sqlx::query(
        "CREATE TABLE dbadmin_calendar_legacy.calendar_task_admissions (
             trigger_id uuid PRIMARY KEY REFERENCES dbadmin_calendar_legacy.calendar_triggers(id) ON DELETE RESTRICT,
             task_id uuid NOT NULL UNIQUE
         )",
    )
    .execute(&mut *connection)
    .await?;
    for batch in admissions.chunks(256) {
        let (triggers, tasks): (Vec<_>, Vec<_>) = batch.iter().copied().unzip();
        sqlx::query(
            "INSERT INTO dbadmin_calendar_legacy.calendar_task_admissions (trigger_id,task_id)
             SELECT * FROM unnest($1::uuid[], $2::uuid[])",
        )
        .bind(triggers)
        .bind(tasks)
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}
