//! Establish the read baseline for room history written before durable cursors.

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, NativeAction, Trigger, sql_diagnostic};

pub(super) struct BaselineUnread;

impl NativeAction for BaselineUnread {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.chat.baseline_durable_unread_state",
            phase: "after_expand",
            checksum: "v1-backfill-authors-and-baseline-existing-room-history",
            required: true,
            compatible_checksums: &[],
            requires_schema: &[
                "messenger_messages.journal_position",
                "messenger_messages.messenger_room_id",
                "messenger_messages.sender_messenger_user_id",
                "messenger_messages.service_id",
                "messenger_messages.metadata",
                "messenger_users.id",
                "messenger_users.service_id",
                "messenger_users.external_id",
                "messenger_room_users.room_id",
                "messenger_room_users.read_through_position",
            ],
            when_any: &[
                Trigger::ColumnAdded("messenger_messages.journal_position"),
                Trigger::ColumnAdded("messenger_messages.sender_messenger_user_id"),
                Trigger::ColumnAdded("messenger_messages.counts_as_unread"),
                Trigger::ColumnAdded("messenger_room_users.read_through_position"),
            ],
        }
    }

    async fn satisfied(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        database: &Settings,
    ) -> Result<bool, String> {
        // As before, only an unbaselined membership makes this one-time action
        // necessary. Missing authors alone do not reopen room history.
        query_scalar(
            "SELECT NOT EXISTS (
               SELECT 1
                 FROM public.messenger_room_users membership
                 JOIN (
                    SELECT messenger_room_id AS room_id, MAX(journal_position) AS position
                      FROM public.messenger_messages WHERE messenger_room_id IS NOT NULL
                     GROUP BY messenger_room_id
                 ) latest ON latest.room_id = membership.room_id
                WHERE membership.read_through_position IS NULL
                   OR membership.read_through_position < latest.position
             )",
        )
        .fetch_one(&mut **tx)
        .await
        .map_err(|error| sql_diagnostic(database, "check historical Chat read cursors", &error))
    }

    async fn apply(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        database: &Settings,
        _previously_completed: bool,
    ) -> Result<(), String> {
        query(
            "UPDATE public.messenger_messages message
                SET sender_messenger_user_id = sender.id
               FROM public.messenger_users sender
              WHERE message.sender_messenger_user_id IS NULL
                AND message.service_id = sender.service_id
                AND NULLIF(message.metadata ->> 'sender_id', '') = sender.external_id",
        )
        .execute(&mut **tx)
        .await
        .map_err(|error| sql_diagnostic(database, "backfill historical Chat message senders", &error))?;
        query(
            "UPDATE public.messenger_room_users membership
                SET read_through_position = latest.position
               FROM (
                  SELECT messenger_room_id AS room_id, MAX(journal_position) AS position
                    FROM public.messenger_messages WHERE messenger_room_id IS NOT NULL
                   GROUP BY messenger_room_id
               ) latest
              WHERE membership.room_id = latest.room_id
                AND (
                    membership.read_through_position IS NULL
                    OR membership.read_through_position < latest.position
                )",
        )
        .execute(&mut **tx)
        .await
        .map_err(|error| sql_diagnostic(database, "baseline historical Chat room cursors", &error))?;
        Ok(())
    }
}
