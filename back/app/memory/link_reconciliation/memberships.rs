//! Rebuild private contact ownership and exact Topic/contact scopes from the
//! same source snapshot used for canonical links, under the writer lock.
use super::Counts;
use sqlx::{Executor, PgConnection};

#[cfg(test)]
#[path = "../tests/link_reconciliation/memberships/mod.rs"]
mod tests;

pub(super) async fn apply(db: &mut PgConnection, counts: &mut Counts) -> Result<(), sqlx::Error> {
    let (ambiguous, created, updated, removed): (i64, i64, i64, i64) =
        sqlx::query_as(include_str!("memberships/contacts.sql"))
            .bind(counts.scope_item_id)
            .fetch_one(&mut *db)
            .await?;
    counts.incomplete_sources += ambiguous;
    counts.contact_memberships_created += created;
    counts.contact_memberships_updated += updated;
    counts.contact_memberships_removed += removed;

    sqlx::query(
        "INSERT INTO public.memory_topic_contact_scopes
             (id,owner_agent_id,topic_item_id,contact_item_id)
         SELECT gen_random_uuid(),s.* FROM (
             SELECT DISTINCT owner_agent_id,topic_item_id,contact_item_id
             FROM pg_temp.memory_reconcile_sources
             WHERE topic_item_id IS NOT NULL AND contact_item_id IS NOT NULL
         ) s ON CONFLICT (owner_agent_id,topic_item_id,contact_item_id) DO NOTHING",
    )
    .execute(&mut *db)
    .await?;
    sqlx::query(include_str!("memberships/delta.sql"))
        .bind(counts.scope_item_id)
        .execute(&mut *db)
        .await?;
    let (created, updated, removed): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE id IS NULL),
                count(*) FILTER (WHERE id IS NOT NULL AND scope_id IS NOT NULL),
                count(*) FILTER (WHERE scope_id IS NULL)
         FROM pg_temp.memory_scope_delta",
    )
    .fetch_one(&mut *db)
    .await?;
    counts.topic_contact_memberships_created += created;
    counts.topic_contact_memberships_updated += updated;
    counts.topic_contact_memberships_removed += removed;
    db.execute(include_str!("memberships/write.sql")).await?;
    Ok(())
}
