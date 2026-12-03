//! Close the historical inbound admission cutover without replaying delivery.

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};

const KEY: &str = "app.messenger.close_legacy_inbound_admissions";

// Task snapshots also contain unrelated, authored values. CASE guards the
// historical UUID cast independently of the PostgreSQL join plan.
const SNAPSHOT_MATCH: &str = "
    message.id = CASE WHEN (task.data ->> 'message_id')
         ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[1-5][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$'
         THEN (task.data ->> 'message_id')::uuid END";

const ACTIVE_TASK: &str = "task.status IN ('CREATE', 'PAUSE', 'DISPATCH', 'EXEC', 'PLAN')";
const ACTIVE_ROUND: &str = "round_.status IN ('FROZEN', 'CLAIMED', 'RUNNING')";

fn replayed_rounds() -> String {
    format!(
        "SELECT round_.id
         FROM public.conversation_rounds AS round_
         JOIN public.conversation_round_messages AS membership
           ON membership.round_id = round_.id AND membership.role = 'input'
         JOIN public.messenger_messages AS message ON message.id = membership.message_id
         WHERE {ACTIVE_ROUND} AND round_.created_at > message.created_at + interval '1 hour'",
    )
}

fn replayed_task_snapshots() -> String {
    format!(
        "SELECT task.id
         FROM public.tasks AS task
         JOIN public.messenger_messages AS message ON {SNAPSHOT_MATCH}
         WHERE {ACTIVE_TASK} AND task.created_at > message.created_at + interval '1 hour'",
    )
}

async fn statement(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, step: &str, sql: &str,
) -> Result<(), String> {
    query(sql).execute(&mut **tx).await.map_err(|error| sql_diagnostic(database, step, &error))?;
    Ok(())
}

struct CloseLegacyInboundAdmissions;

impl NativeAction for CloseLegacyInboundAdmissions {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: KEY,
            phase: "after_expand",
            checksum: "v1-quarantine-replays-and-durable-task-key",
            required: true,
            compatible_checksums: &[],
            requires_schema: &[
                "tasks.messenger_message_id", "task_attempts", "messenger_messages",
                "conversation_rounds", "conversation_round_attempts", "conversation_round_messages",
                "conversation_task_links",
            ],
            when_any: &[Trigger::ColumnAdded("tasks.messenger_message_id")],
        }
    }

    fn can_resume_on_current_schema(&self) -> bool {
        // All historical evidence used by this action survives contraction.
        true
    }

    async fn satisfied(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<bool, String> {
        let replayed_tasks = replayed_task_snapshots();
        let replayed_rounds = replayed_rounds();
        // The old ORM postcondition excluded deleted journal entries. When
        // there is a cutover to do, the SQL effect includes that history.
        let sql = format!(
            "SELECT NOT EXISTS (
                 SELECT 1 FROM public.messenger_messages
                 WHERE direction = 'inbound' AND status = 'received' AND deleted_at IS NULL
             ) AND NOT EXISTS ({replayed_tasks}) AND NOT EXISTS ({replayed_rounds})",
        );
        query_scalar(&sql).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "check historical Messenger admissions", &error))
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        let replayed_rounds = replayed_rounds();
        let replayed_tasks = replayed_task_snapshots();
        statement(tx, database, "find replayed Conversation rounds", &format!(
            "CREATE TEMP TABLE galaris_replayed_round_ids ON COMMIT DROP AS
             SELECT DISTINCT id FROM ({replayed_rounds}) AS candidates",
        )).await?;
        statement(tx, database, "find replayed Messenger tasks", &format!(
            "CREATE TEMP TABLE galaris_replayed_task_ids ON COMMIT DROP AS
             {replayed_tasks}
             UNION
             SELECT link.task_id FROM public.conversation_task_links AS link
             JOIN pg_temp.galaris_replayed_round_ids AS replayed ON replayed.id = link.round_id
             JOIN public.tasks AS task ON task.id = link.task_id WHERE {ACTIVE_TASK}",
        )).await?;

        statement(tx, database, "cancel live replayed Task attempts",
            "UPDATE public.task_attempts AS attempt
             SET status = 'CANCELLED', retryable = false,
                 error = COALESCE(attempt.error, 'Quarantined historical Messenger replay.'),
                 finished_at = COALESCE(attempt.finished_at, now())
             FROM pg_temp.galaris_replayed_task_ids AS replayed
             WHERE attempt.task_id = replayed.id
               AND attempt.status IN ('CLAIMED', 'RETRY', 'WAITING_CHILDREN')",
        ).await?;
        statement(tx, database, "quarantine replayed Messenger tasks", &format!(
            "UPDATE public.tasks AS task
             SET status = 'ERROR', paused = false, cancel_requested = true,
                 lease_token = NULL, lease_owner = NULL, lease_expires_at = NULL, next_attempt_at = NULL,
                 last_error = 'Quarantined historical Messenger replay during idempotency cutover.',
                 feedback = COALESCE(task.feedback, 'Historical Messenger replay quarantined before execution.'),
                 data = COALESCE(task.data, '{{}}'::jsonb)
                     || jsonb_build_object('quarantined_messenger_replay', true),
                 revision = task.revision + 1, updated_at = now()
             FROM pg_temp.galaris_replayed_task_ids AS replayed
             WHERE task.id = replayed.id AND {ACTIVE_TASK}",
        )).await?;
        statement(tx, database, "cancel live replayed Conversation attempts",
            "UPDATE public.conversation_round_attempts AS attempt
             SET status = 'CANCELLED',
                 error = COALESCE(attempt.error, 'Quarantined historical Messenger replay.'),
                 finished_at = COALESCE(attempt.finished_at, now())
             FROM pg_temp.galaris_replayed_round_ids AS replayed
             WHERE attempt.round_id = replayed.id AND attempt.status IN ('CLAIMED', 'RUNNING')",
        ).await?;
        statement(tx, database, "close replayed Conversation inputs",
            "UPDATE public.conversation_round_messages AS membership
             SET consumed_at = COALESCE(membership.consumed_at, now())
             FROM pg_temp.galaris_replayed_round_ids AS replayed
             WHERE membership.round_id = replayed.id AND membership.role = 'input'",
        ).await?;
        statement(tx, database, "quarantine replayed Conversation rounds", &format!(
            "UPDATE public.conversation_rounds AS round_
             SET status = 'CANCELLED', delivery_state = 'SKIPPED',
                 lease_token = NULL, lease_owner = NULL, lease_expires_at = NULL,
                 last_error = 'Quarantined historical Messenger replay during idempotency cutover.',
                 finished_at = COALESCE(round_.finished_at, now())
             FROM pg_temp.galaris_replayed_round_ids AS replayed
             WHERE round_.id = replayed.id AND {ACTIVE_ROUND}",
        )).await?;

        statement(tx, database, "restore exact historical Messenger Task keys", &format!(
            "WITH ranked AS (
                 SELECT task.id AS task_id, message.id AS message_id,
                        row_number() OVER (
                            PARTITION BY message.id
                            ORDER BY (task.messenger_message_id IS NOT NULL) DESC, task.created_at, task.id
                        ) AS ordinal
                 FROM public.tasks AS task
                 JOIN public.messenger_messages AS message ON {SNAPSHOT_MATCH}
                 WHERE task.deleted_at IS NULL
             )
             UPDATE public.tasks AS task
             SET messenger_message_id = ranked.message_id,
                 revision = task.revision + 1, updated_at = now()
             FROM ranked
             WHERE task.id = ranked.task_id AND ranked.ordinal = 1 AND task.messenger_message_id IS NULL",
        )).await?;
        statement(tx, database, "close historical Messenger journal admissions",
            "UPDATE public.messenger_messages
             SET status = 'admitted', last_error = NULL, updated_at = now()
             WHERE direction = 'inbound' AND status = 'received'",
        ).await
    }
}

pub(super) fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register("app.messenger", CloseLegacyInboundAdmissions)
}
