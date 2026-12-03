"""Released Messenger admission cutover for a binary without the compiled action."""

from sqlalchemy import func, select, text
from sqlalchemy.ext.asyncio import AsyncSession

from app.messenger.models import Message
from core.dbadmin import SchemaTransitionSet


def adds_durable_messenger_task_key(transitions: SchemaTransitionSet) -> bool:
    return transitions.column_added("tasks", "messenger_message_id")


async def backfill_messenger_admissions(
    session: AsyncSession,
    _transitions: SchemaTransitionSet,
) -> None:
    """Close the legacy admission cutover before any listener can start.

    Older releases persisted inbound messages as ``received`` even after their business effect
    completed. They must be treated as admitted at the schema cutover; replaying them is less safe
    than accepting the historical receipt because the old workflow had no durable effect key.
    UUID-shaped Task snapshots are also linked to one canonical message, preferring the oldest
    Task when historical duplicates exist.
    """

    # Repair the rollout incident before listeners start. A Task or conversation round created
    # more than one hour after its canonical input is not a delayed worker attempt: admission is
    # synchronous, so this gap proves that a provider history item was replayed as new work. Keep
    # terminal outcomes for audit, but quarantine unfinished effects and their live attempts.
    await session.execute(
        text("DROP TABLE IF EXISTS pg_temp.galaris_replayed_task_ids")
    )
    await session.execute(
        text("DROP TABLE IF EXISTS pg_temp.galaris_replayed_round_ids")
    )
    await session.execute(
        text(
            """
            CREATE TEMP TABLE galaris_replayed_round_ids ON COMMIT DROP AS
            SELECT DISTINCT round_.id
              FROM conversation_rounds AS round_
              JOIN conversation_round_messages AS membership
                ON membership.round_id = round_.id
               AND membership.role = 'input'
              JOIN messenger_messages AS message
                ON message.id = membership.message_id
             WHERE round_.status IN ('FROZEN', 'CLAIMED', 'RUNNING')
               AND round_.created_at > message.created_at + interval '1 hour'
            """
        )
    )
    await session.execute(
        text(
            """
            CREATE TEMP TABLE galaris_replayed_task_ids ON COMMIT DROP AS
            SELECT DISTINCT task.id
              FROM tasks AS task
              JOIN messenger_messages AS message
                ON (task.data ->> 'message_id')
                   ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[1-5][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$'
               AND message.id = (task.data ->> 'message_id')::uuid
             WHERE task.status IN ('CREATE', 'PAUSE', 'DISPATCH', 'EXEC', 'PLAN')
               AND task.created_at > message.created_at + interval '1 hour'
            UNION
            SELECT link.task_id
              FROM conversation_task_links AS link
              JOIN galaris_replayed_round_ids AS replayed ON replayed.id = link.round_id
              JOIN tasks AS task ON task.id = link.task_id
             WHERE task.status IN ('CREATE', 'PAUSE', 'DISPATCH', 'EXEC', 'PLAN')
            """
        )
    )
    await session.execute(
        text(
            """
            UPDATE task_attempts AS attempt
               SET status = 'CANCELLED',
                   retryable = false,
                   error = COALESCE(attempt.error, 'Quarantined historical Messenger replay.'),
                   finished_at = COALESCE(attempt.finished_at, now())
              FROM galaris_replayed_task_ids AS replayed
             WHERE attempt.task_id = replayed.id
               AND attempt.status IN ('CLAIMED', 'RETRY', 'WAITING_CHILDREN')
            """
        )
    )
    await session.execute(
        text(
            """
            UPDATE tasks AS task
               SET status = 'ERROR',
                   paused = false,
                   cancel_requested = true,
                   lease_token = NULL,
                   lease_owner = NULL,
                   lease_expires_at = NULL,
                   next_attempt_at = NULL,
                   last_error = 'Quarantined historical Messenger replay during idempotency cutover.',
                   feedback = COALESCE(
                       task.feedback,
                       'Historical Messenger replay quarantined before execution.'
                   ),
                   data = COALESCE(task.data, '{}'::jsonb)
                       || jsonb_build_object('quarantined_messenger_replay', true),
                   revision = task.revision + 1,
                   updated_at = now()
              FROM galaris_replayed_task_ids AS replayed
             WHERE task.id = replayed.id
               AND task.status IN ('CREATE', 'PAUSE', 'DISPATCH', 'EXEC', 'PLAN')
            """
        )
    )
    await session.execute(
        text(
            """
            UPDATE conversation_round_attempts AS attempt
               SET status = 'CANCELLED',
                   error = COALESCE(attempt.error, 'Quarantined historical Messenger replay.'),
                   finished_at = COALESCE(attempt.finished_at, now())
              FROM galaris_replayed_round_ids AS replayed
             WHERE attempt.round_id = replayed.id
               AND attempt.status IN ('CLAIMED', 'RUNNING')
            """
        )
    )
    await session.execute(
        text(
            """
            UPDATE conversation_round_messages AS membership
               SET consumed_at = COALESCE(membership.consumed_at, now())
              FROM galaris_replayed_round_ids AS replayed
             WHERE membership.round_id = replayed.id
               AND membership.role = 'input'
            """
        )
    )
    await session.execute(
        text(
            """
            UPDATE conversation_rounds AS round_
               SET status = 'CANCELLED',
                   delivery_state = 'SKIPPED',
                   lease_token = NULL,
                   lease_owner = NULL,
                   lease_expires_at = NULL,
                   last_error = 'Quarantined historical Messenger replay during idempotency cutover.',
                   finished_at = COALESCE(round_.finished_at, now())
              FROM galaris_replayed_round_ids AS replayed
             WHERE round_.id = replayed.id
               AND round_.status IN ('FROZEN', 'CLAIMED', 'RUNNING')
            """
        )
    )

    await session.execute(
        text(
            """
            WITH ranked AS (
                SELECT
                    task.id AS task_id,
                    message.id AS message_id,
                    row_number() OVER (
                        PARTITION BY message.id
                        ORDER BY
                            (task.messenger_message_id IS NOT NULL) DESC,
                            task.created_at ASC,
                            task.id ASC
                    ) AS ordinal
                FROM tasks AS task
                JOIN messenger_messages AS message
                  ON (task.data ->> 'message_id')
                     ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[1-5][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$'
                 AND message.id = (task.data ->> 'message_id')::uuid
                WHERE task.deleted_at IS NULL
            )
            UPDATE tasks AS task
               SET messenger_message_id = ranked.message_id,
                   revision = task.revision + 1,
                   updated_at = now()
              FROM ranked
             WHERE task.id = ranked.task_id
               AND ranked.ordinal = 1
               AND task.messenger_message_id IS NULL
            """
        )
    )
    await session.execute(
        text(
            """
            UPDATE messenger_messages
               SET status = 'admitted',
                   last_error = NULL,
                   updated_at = now()
             WHERE direction = 'inbound'
               AND status = 'received'
            """
        )
    )


async def legacy_messenger_admissions_are_closed(
    session: AsyncSession,
    _transitions: SchemaTransitionSet,
) -> bool:
    pending = await session.scalar(
        select(func.count())
        .select_from(Message)
        .where(Message.direction == "inbound", Message.status == "received")
    )
    active_replays = await session.scalar(
        text(
            """
            SELECT count(*)
              FROM tasks AS task
              JOIN messenger_messages AS message
                ON (task.data ->> 'message_id')
                   ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[1-5][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$'
               AND message.id = (task.data ->> 'message_id')::uuid
             WHERE task.status IN ('CREATE', 'PAUSE', 'DISPATCH', 'EXEC', 'PLAN')
               AND task.created_at > message.created_at + interval '1 hour'
            """
        )
    )
    active_replayed_rounds = await session.scalar(
        text(
            """
            SELECT count(DISTINCT round_.id)
              FROM conversation_rounds AS round_
              JOIN conversation_round_messages AS membership
                ON membership.round_id = round_.id
               AND membership.role = 'input'
              JOIN messenger_messages AS message ON message.id = membership.message_id
             WHERE round_.status IN ('FROZEN', 'CLAIMED', 'RUNNING')
               AND round_.created_at > message.created_at + interval '1 hour'
            """
        )
    )
    return (
        int(pending or 0) == 0
        and int(active_replays or 0) == 0
        and int(active_replayed_rounds or 0) == 0
    )
