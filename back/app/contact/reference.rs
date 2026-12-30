use std::collections::BTreeMap;

use sqlx::PgConnection;
use uuid::Uuid;

/// Model-facing names come only from the agent's live contact directory.
pub(crate) async fn labels(
    db: &mut PgConnection,
    agent: i32,
    ids: &[Uuid],
) -> Result<BTreeMap<Uuid, String>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows = sqlx::query_as::<_, (Uuid, String, serde_json::Value)>(
        "SELECT id, title, metadata FROM public.memory_items
         WHERE owner_agent_id=$1 AND id=ANY($2) AND source_managed
           AND managed_source_kind='messenger_contact' AND deleted_at IS NULL",
    )
    .bind(agent)
    .bind(ids)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|(id, title, metadata)| {
        (id, super::directory::display_name(&metadata, &title, &[]))
    }).collect())
}

/// Use the same lock as directory merges and forgetting during migration.
pub(crate) async fn validate(
    db: &mut PgConnection,
    agent: i32,
    contact: Uuid,
) -> Result<bool, sqlx::Error> {
    super::edits::lock_directory(db, agent).await?;
    valid_projection(db, agent, contact).await
}

async fn valid_projection(
    db: &mut PgConnection,
    agent: i32,
    contact: Uuid,
) -> Result<bool, sqlx::Error> {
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

/// A direct Chat must resolve to one private contact across both addresses.
pub(crate) async fn matches_chat_identity(
    db: &mut PgConnection,
    agent: i32,
    user: i32,
    contact: Uuid,
) -> Result<bool, sqlx::Error> {
    Ok(matches!(chat_identity(db,agent,user).await?, ChatIdentity::Linked(id) if id == contact))
}

pub(crate) enum ChatIdentity {
    Unlinked,
    Linked(Uuid),
    Conflict,
}

pub(crate) async fn chat_identity(
    db: &mut PgConnection,
    agent: i32,
    user: i32,
) -> Result<ChatIdentity, sqlx::Error> {
    super::edits::lock_directory(db, agent).await?;
    let ids = sqlx::query_scalar::<_,Uuid>(
        "SELECT contact_item_id FROM public.memory_contact_identities
         WHERE owner_agent_id=$1 AND ((identity_kind='galaris_user' AND galaris_user_id=$2)
            OR (identity_kind='messenger' AND namespace='internal' AND external_id='user:'||$2::integer::text))
         FOR SHARE")
        .bind(agent).bind(user).fetch_all(&mut *db).await?;
    let Some(&contact) = ids.first() else {
        return Ok(ChatIdentity::Unlinked);
    };
    if ids.iter().any(|id| *id != contact) || !valid_projection(db, agent, contact).await? {
        return Ok(ChatIdentity::Conflict);
    }
    Ok(ChatIdentity::Linked(contact))
}

pub(crate) type ReferenceCounts = BTreeMap<&'static str, u64>;

/// Local references follow both merging and forgetting. Historical Calendar
/// references are updated separately, without rewriting encrypted iCalendar.
pub(super) async fn replace_links(
    db: &mut PgConnection,
    from: Uuid,
    to: Option<Uuid>,
) -> Result<ReferenceCounts, sqlx::Error> {
    use crate::app::{calendar, conversation, messenger, work};
    let mut result = BTreeMap::new();
    result.insert("messages", messenger::replace_contact_reference(db, from, to).await?);
    result.insert("conversation_rounds", conversation::replace_contact_reference(db, from, to).await?);
    result.insert("tasks", work::replace_contact_reference(db, from, to).await?);
    let (events, revisions) = calendar::replace_contact_reference(db, from, to).await?;
    if events != 0 {
        result.insert("calendar_events", events);
    }
    if revisions != 0 {
        result.insert("calendar_event_revisions", revisions);
    }
    Ok(result)
}
