//! Relocate the duplicate's references without copying contact payloads into
//! Agenda, Messenger or Work. The caller holds the directory and item locks.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{directory::Contact, reference};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Merge {
    pub(super) target_contact_item_id: Uuid,
}

#[derive(Serialize)]
pub(super) struct MergeResult {
    pub(super) contact: Contact,
    pub(super) rewired: BTreeMap<&'static str, u64>,
}

pub(super) async fn rewire(
    db: &mut PgConnection,
    agent: i32,
    from: Uuid,
    to: Uuid,
) -> Result<BTreeMap<&'static str, u64>, sqlx::Error> {
    let mut result = reference::replace_links(db, from, Some(to)).await?;
    sqlx::query("UPDATE public.contact_discovery_jobs SET contact_item_id=$2 WHERE contact_item_id=$1 AND agent_id=$3")
        .bind(from).bind(to).bind(agent).execute(&mut *db).await?;
    sqlx::query("UPDATE public.memory_contact_identities SET contact_item_id=$2 WHERE contact_item_id=$1 AND owner_agent_id=$3")
        .bind(from).bind(to).bind(agent).execute(&mut *db).await?;
    let direct = sqlx::query(
        "UPDATE public.memory_contact_items SET contact_item_id=$2
                              WHERE contact_item_id=$1 AND item_id<>$2 AND owner_agent_id=$3",
    )
    .bind(from)
    .bind(to)
    .bind(agent)
    .execute(&mut *db)
    .await?
    .rows_affected();
    sqlx::query(
        "DELETE FROM public.memory_contact_items WHERE contact_item_id=$1 AND owner_agent_id=$2",
    )
    .bind(from)
    .bind(agent)
    .execute(&mut *db)
    .await?;
    result.insert("memories", direct);
    result.insert(
        "topic_scopes",
        remap_topic_scopes(db, agent, from, to).await?,
    );
    result.insert("memory_links", remap_links(db, from, to).await?);
    remap_associations(db, from, to).await?;
    Ok(result)
}

async fn remap_topic_scopes(
    db: &mut PgConnection,
    agent: i32,
    from: Uuid,
    to: Uuid,
) -> Result<u64, sqlx::Error> {
    let scopes: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT id,topic_item_id FROM public.memory_topic_contact_scopes
         WHERE owner_agent_id=$1 AND contact_item_id=$2 ORDER BY id FOR UPDATE",
    )
    .bind(agent)
    .bind(from)
    .fetch_all(&mut *db)
    .await?;
    for (source, topic) in &scopes {
        let target: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM public.memory_topic_contact_scopes
             WHERE owner_agent_id=$1 AND contact_item_id=$2 AND topic_item_id=$3 FOR UPDATE",
        )
        .bind(agent)
        .bind(to)
        .bind(topic)
        .fetch_optional(&mut *db)
        .await?;
        if let Some(target) = target {
            sqlx::query(
                "DELETE FROM public.memory_topic_contact_items old
                         USING public.memory_topic_contact_items kept
                         WHERE old.scope_id=$1 AND kept.scope_id=$2 AND old.item_id=kept.item_id",
            )
            .bind(source)
            .bind(target)
            .execute(&mut *db)
            .await?;
            sqlx::query(
                "UPDATE public.memory_topic_contact_items SET scope_id=$2 WHERE scope_id=$1",
            )
            .bind(source)
            .bind(target)
            .execute(&mut *db)
            .await?;
            sqlx::query("DELETE FROM public.memory_topic_contact_scopes WHERE id=$1")
                .bind(source)
                .execute(&mut *db)
                .await?;
        } else {
            sqlx::query(
                "UPDATE public.memory_topic_contact_scopes SET contact_item_id=$2 WHERE id=$1",
            )
            .bind(source)
            .bind(to)
            .execute(&mut *db)
            .await?;
        }
    }
    Ok(scopes.len() as u64)
}

async fn remap_links(db: &mut PgConnection, from: Uuid, to: Uuid) -> Result<u64, sqlx::Error> {
    sqlx::query(
        "DELETE FROM public.memory_links edge WHERE (edge.source_item_id=$1 OR edge.target_item_id=$1)
         AND (edge.deleted_at IS NOT NULL OR (edge.source_item_id=$2 OR edge.target_item_id=$2) OR EXISTS (
            SELECT FROM public.memory_links kept WHERE kept.id<>edge.id AND kept.relation_type=edge.relation_type
              AND kept.source_item_id=(CASE WHEN edge.source_item_id=$1 THEN $2 ELSE edge.source_item_id END)
              AND kept.target_item_id=(CASE WHEN edge.target_item_id=$1 THEN $2 ELSE edge.target_item_id END)
         ))",
    ).bind(from).bind(to).execute(&mut *db).await?;
    Ok(sqlx::query(
        "UPDATE public.memory_links SET source_item_id=CASE WHEN source_item_id=$1 THEN $2 ELSE source_item_id END,
             target_item_id=CASE WHEN target_item_id=$1 THEN $2 ELSE target_item_id END
         WHERE source_item_id=$1 OR target_item_id=$1",
    ).bind(from).bind(to).execute(db).await?.rows_affected())
}

async fn remap_associations(
    db: &mut PgConnection,
    from: Uuid,
    to: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM public.memory_associations WHERE (item_a_id=$1 AND item_b_id=$2) OR (item_b_id=$1 AND item_a_id=$2)")
        .bind(from).bind(to).execute(&mut *db).await?;
    sqlx::query(
        "WITH duplicates AS (
            SELECT old.id AS drop_id, kept.id AS keep_id, old.score,old.observations,old.last_observed_at
            FROM public.memory_associations old JOIN public.memory_associations kept ON kept.id<>old.id
              AND kept.item_a_id=(CASE WHEN old.item_a_id=$1 THEN $2 ELSE old.item_a_id END)
              AND kept.item_b_id=(CASE WHEN old.item_b_id=$1 THEN $2 ELSE old.item_b_id END)
            WHERE old.item_a_id=$1 OR old.item_b_id=$1
         ), combined AS (
            UPDATE public.memory_associations kept SET score=greatest(kept.score,duplicates.score),
              observations=kept.observations+duplicates.observations,
              last_observed_at=greatest(kept.last_observed_at,duplicates.last_observed_at)
            FROM duplicates WHERE kept.id=duplicates.keep_id RETURNING duplicates.drop_id
         ) DELETE FROM public.memory_associations WHERE id IN (SELECT drop_id FROM combined)",
    ).bind(from).bind(to).execute(&mut *db).await?;
    sqlx::query(
        "UPDATE public.memory_associations SET item_a_id=CASE WHEN item_a_id=$1 THEN $2 ELSE item_a_id END,
            item_b_id=CASE WHEN item_b_id=$1 THEN $2 ELSE item_b_id END WHERE item_a_id=$1 OR item_b_id=$1",
    ).bind(from).bind(to).execute(db).await?;
    Ok(())
}
