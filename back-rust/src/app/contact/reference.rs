use std::collections::BTreeMap;

use sqlx::PgConnection;
use uuid::Uuid;

/// Use the same lock as directory merges and forgetting during migration.
pub(crate) async fn validate(
    db: &mut PgConnection,
    agent: i32,
    contact: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(38172,$1)")
        .bind(agent)
        .execute(&mut *db)
        .await?;
    Ok(sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.memory_items WHERE id=$1 AND owner_agent_id=$2
         AND source_managed AND managed_source_kind='messenger_contact' AND deleted_at IS NULL
         FOR SHARE",
    )
    .bind(contact)
    .bind(agent)
    .fetch_optional(db)
    .await?
    .is_some())
}

pub(crate) type ReferenceCounts = BTreeMap<&'static str, u64>;

/// Local references follow both merging and forgetting. Historical Calendar
/// references are updated separately, without rewriting encrypted iCalendar.
pub(super) async fn replace_links(
    db: &mut PgConnection,
    from: Uuid,
    to: Option<Uuid>,
) -> Result<ReferenceCounts, sqlx::Error> {
    let mut result = BTreeMap::new();
    for (name, query) in [
        (
            "messages",
            "UPDATE public.messenger_messages SET contact_memory_item_id=$2
             WHERE contact_memory_item_id=$1 AND ($2::uuid IS NULL OR deleted_at IS NULL)",
        ),
        (
            "conversation_rounds",
            "UPDATE public.conversation_rounds SET contact_memory_item_id=$2 WHERE contact_memory_item_id=$1",
        ),
        (
            "tasks",
            "UPDATE public.work SET contact_memory_item_id=$2
             WHERE contact_memory_item_id=$1 AND ($2::uuid IS NULL OR deleted_at IS NULL)",
        ),
        (
            "calendar_events",
            "UPDATE public.calendar_events SET contact_id=$2 WHERE contact_id=$1",
        ),
        (
            "calendar_event_revisions",
            "UPDATE public.calendar_event_revisions SET contact_id=$2 WHERE contact_id=$1",
        ),
    ] {
        let count = sqlx::query(query)
            .bind(from)
            .bind(to)
            .execute(&mut *db)
            .await?
            .rows_affected();
        if count != 0 || !name.starts_with("calendar_") {
            result.insert(name, count);
        }
    }
    Ok(result)
}
