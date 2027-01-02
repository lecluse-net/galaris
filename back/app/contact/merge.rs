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
    result.insert("memory_links", crate::app::contact::memory_port::merge_contact_links(db, from, to).await?);
    Ok(result)
}

async fn remap_topic_scopes(
    db: &mut PgConnection,
    agent: i32,
    from: Uuid,
    to: Uuid,
) -> Result<u64, sqlx::Error> {
    // Lock overlapping scopes in stable order. Membership uniqueness
    // requires deleting duplicates before moving the remaining members.
    let rows: Vec<(Uuid, Uuid, Uuid)> = sqlx::query_as(
        "SELECT s.id,s.contact_item_id,s.topic_item_id
         FROM public.memory_topic_contact_scopes s
         WHERE s.owner_agent_id=$1 AND (s.contact_item_id=$2 OR
           (s.contact_item_id=$3 AND EXISTS (
              SELECT FROM public.memory_topic_contact_scopes source
              WHERE source.owner_agent_id=$1 AND source.contact_item_id=$2
                AND source.topic_item_id=s.topic_item_id)))
         ORDER BY s.id FOR UPDATE OF s",
    ).bind(agent).bind(from).bind(to).fetch_all(&mut *db).await?;
    let targets: BTreeMap<_, _> = rows.iter()
        .filter_map(|&(id, contact, topic)| (contact == to).then_some((topic, id)))
        .collect();
    let mut sources = Vec::new();
    let mut kept = Vec::new();
    let mut moved = Vec::new();
    for (id, contact, topic) in rows {
        if contact != from {
            continue;
        }
        if let Some(target) = targets.get(&topic) {
            sources.push(id);
            kept.push(*target);
        } else {
            moved.push(id);
        }
    }
    if !sources.is_empty() {
        sqlx::query(
            "DELETE FROM public.memory_topic_contact_items old
             USING public.memory_topic_contact_items kept,
                   unnest($1::uuid[],$2::uuid[]) AS scope(source,target)
             WHERE old.scope_id=scope.source AND kept.scope_id=scope.target
               AND old.item_id=kept.item_id",
        ).bind(&sources).bind(&kept).execute(&mut *db).await?;
        sqlx::query(
            "UPDATE public.memory_topic_contact_items item SET scope_id=scope.target
             FROM unnest($1::uuid[],$2::uuid[]) AS scope(source,target)
             WHERE item.scope_id=scope.source",
        ).bind(&sources).bind(kept).execute(&mut *db).await?;
        sqlx::query("DELETE FROM public.memory_topic_contact_scopes WHERE id=ANY($1)")
            .bind(&sources).execute(&mut *db).await?;
    }
    if !moved.is_empty() {
        sqlx::query("UPDATE public.memory_topic_contact_scopes SET contact_item_id=$2 WHERE id=ANY($1)")
            .bind(&moved).bind(to).execute(db).await?;
    }
    Ok((sources.len() + moved.len()) as u64)
}
