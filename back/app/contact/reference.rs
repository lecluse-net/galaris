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
    sqlx::query("SELECT pg_advisory_xact_lock(38172,$1)")
        .bind(agent)
        .execute(&mut *db)
        .await?;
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
