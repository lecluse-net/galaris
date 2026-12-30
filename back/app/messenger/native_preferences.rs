//! Local viewer preferences belong to a canonical Messenger membership.

use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::native_history::{membership, membership_for_update};
use super::native_recipients::IdentityMapping;
use crate::core::events::Fact;

pub(crate) enum Link {
    Linked(IdentityMapping),
    Conflict,
    Unavailable,
}

/// Replacing a personal link and notifying its owner is a single transaction.
/// A conflict on either unique key must roll back the old link's removal.
pub(crate) async fn link_identity(
    db: &mut Transaction<'_, Postgres>,
    user: i32,
    service: i32,
    external: &str,
) -> Result<Link, sqlx::Error> {
    let available = sqlx::query(
        "SELECT id FROM public.services WHERE id=$1 AND code <> 'chat'
           AND messenger_config IS NOT NULL FOR SHARE",
    )
    .bind(service)
    .fetch_optional(&mut **db)
    .await?;
    if available.is_none() {
        return Ok(Link::Unavailable);
    }

    // Lock both identities in a stable order even if two users try to swap.
    let current = sqlx::query_as::<_, IdentityMapping>(
        "WITH linked AS MATERIALIZED (
             SELECT service_id,external_id,display_name,galaris_user_id,is_ai,agent_id,deleted_at,deleted_by
             FROM public.messenger_users
             WHERE service_id=$1 AND (galaris_user_id=$2 OR external_id=$3)
             ORDER BY id FOR UPDATE
         )
         SELECT s.id AS service_id, s.code AS service_code, s.label AS service_label,
                lower(trim(coalesce(nullif(s.messenger_config->>'service',''), s.code))) AS source,
                linked.external_id, linked.display_name
         FROM linked JOIN public.services s ON s.id=linked.service_id
         WHERE linked.galaris_user_id=$2 AND linked.external_id=$3
           AND NOT linked.is_ai AND linked.agent_id IS NULL
           AND linked.deleted_at IS NULL AND linked.deleted_by IS NULL",
    )
    .bind(service)
    .bind(user)
    .bind(external)
    .fetch_optional(&mut **db)
    .await?;
    if let Some(mapping) = current {
        return Ok(Link::Linked(mapping));
    }
    // Directory reconciliation can turn a linked identity into a bot. Only
    // the replacement must still be human. Preserve any agent association.
    sqlx::query(
        "UPDATE public.messenger_users SET galaris_user_id=NULL, updated_by=$2, updated_at=now()
         WHERE service_id=$1 AND galaris_user_id=$2 AND external_id<>$3",
    )
    .bind(service)
    .bind(user)
    .bind(external)
    .execute(&mut **db)
    .await?;

    let mapping = sqlx::query_as::<_, IdentityMapping>(
        "WITH linked AS (
             INSERT INTO public.messenger_users AS human
                 (id,service_id,galaris_user_id,external_id,display_name,created_by,updated_by)
             VALUES(gen_random_uuid(),$1,$2,$3,left($3,500),$2,$2)
             ON CONFLICT(service_id,external_id) DO UPDATE SET
                 galaris_user_id=$2, updated_by=$2, updated_at=now(),
                 deleted_at=NULL, deleted_by=NULL
             WHERE NOT human.is_ai AND human.agent_id IS NULL
               AND (human.galaris_user_id IS NULL OR human.galaris_user_id=$2)
             RETURNING service_id,external_id,display_name
         )
         SELECT s.id AS service_id, s.code AS service_code, s.label AS service_label,
                lower(trim(coalesce(nullif(s.messenger_config->>'service',''), s.code))) AS source,
                linked.external_id, linked.display_name
         FROM linked JOIN public.services s ON s.id=linked.service_id",
    )
    .bind(service)
    .bind(user)
    .bind(external)
    .fetch_optional(&mut **db)
    .await;
    let mapping = match mapping {
        Ok(Some(mapping)) => mapping,
        Ok(None) => return Ok(Link::Conflict),
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => return Ok(Link::Conflict),
        Err(error) => return Err(error),
    };
    crate::core::websocket::notify(
        db,
        "chat.scope_changed",
        None,
        serde_json::json!({"user_id":user}),
    )
    .await?;
    Ok(Link::Linked(mapping))
}

// Remote identities need an explicit link to the current account. A provider's
// opaque user:<id> must never be treated as a native Chat identity.
pub(super) async fn external_membership(
    db: &mut Transaction<'_, Postgres>,
    room: Uuid,
    viewer: i32,
    update_member: bool,
) -> Result<Option<(Uuid, i32)>, sqlx::Error> {
    let lock = if update_member {
        "FOR NO KEY UPDATE OF m"
    } else {
        "FOR SHARE OF m"
    };
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT i.id, a.id FROM public.messenger_rooms r
         JOIN public.connections c ON c.id=r.connection_id
         JOIN public.services s ON s.id=c.service_id AND s.code <> 'chat'
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         JOIN public.messenger_room_users m ON m.room_id=r.id
         JOIN public.messenger_users i ON i.id=m.user_id AND i.service_id=s.id
         WHERE r.id=$1 AND r.conversation_type='text' AND r.deleted_at IS NULL
           AND i.galaris_user_id=$2 AND i.deleted_at IS NULL AND NOT i.is_ai
         FOR SHARE OF r,c,s,a,i {lock}",
    )))
    .bind(room)
    .bind(viewer)
    .fetch_optional(&mut **db)
    .await
}

/// Personal preferences can refer to read-only bridges as well as native rooms.
pub(crate) async fn conversation_agent(
    db: &mut Transaction<'_, Postgres>,
    room: Uuid,
    viewer: i32,
) -> Result<Option<i32>, sqlx::Error> {
    if let Some(member) = membership(db, room, viewer).await? {
        return Ok(Some(member.agent_id));
    }
    Ok(external_membership(db, room, viewer, false)
        .await?
        .map(|(_, agent)| agent))
}

pub(crate) enum Change<'a> {
    Mute(bool),
    Archive(bool),
    Presentation {
        label: &'a str,
        show_last_message: bool,
    },
}

/// A missing membership denies the change. A successful replay has no facts.
pub(crate) async fn update(
    db: &mut Transaction<'_, Postgres>,
    room: Uuid,
    viewer: i32,
    change: Change<'_>,
) -> Result<Option<Vec<Fact>>, sqlx::Error> {
    let identity = match membership_for_update(db, room, viewer).await? {
        Some(member) => member.identity_id,
        None => {
            let Some((identity, _)) = external_membership(db, room, viewer, true).await? else {
                return Ok(None);
            };
            identity
        }
    };
    let mut facts = Vec::new();
    match change {
        Change::Mute(muted) => {
            // The membership is locked above. A retry of the same value still
            // succeeds without waking the viewer's other sessions again.
            let result = sqlx::query(
                "UPDATE public.messenger_room_users SET muted=$3
                 WHERE room_id=$1 AND user_id=$2 AND muted IS DISTINCT FROM $3",
            )
            .bind(room)
            .bind(identity)
            .bind(muted)
            .execute(&mut **db)
            .await?;
            if result.rows_affected() != 0 {
                crate::core::websocket::notify(
                    db,
                    "chat.scope_changed",
                    None,
                    serde_json::json!({"user_id":viewer}),
                )
                .await?;
                facts.push(if muted { Fact::ChatRoomMuted } else { Fact::ChatRoomUnmuted });
            }
        }
        Change::Archive(archived) => {
            let result = sqlx::query(
                "UPDATE public.messenger_room_users SET archived=$3
                 WHERE room_id=$1 AND user_id=$2 AND archived IS DISTINCT FROM $3",
            )
            .bind(room)
            .bind(identity)
            .bind(archived)
            .execute(&mut **db)
            .await?;
            if result.rows_affected() != 0 {
                facts.push(if archived { Fact::ChatRoomArchived } else { Fact::ChatRoomUnarchived });
            }
        }
        Change::Presentation { label, show_last_message } => {
            // Compare the label displayed to this member, including the room
            // fallback. The member and room are already locked above.
            let changes = sqlx::query_as::<_, (bool, bool)>(
                "UPDATE public.messenger_room_users m SET custom_label=$3,show_last_message=$4
                 FROM public.messenger_room_users previous
                 JOIN public.messenger_rooms r ON r.id=previous.room_id
                 WHERE m.room_id=$1 AND m.user_id=$2
                   AND previous.room_id=m.room_id AND previous.user_id=m.user_id
                   AND (m.custom_label,m.show_last_message) IS DISTINCT FROM ($3,$4)
                 RETURNING coalesce(nullif(previous.custom_label,''),r.label) IS DISTINCT FROM $3,
                           previous.show_last_message IS DISTINCT FROM $4",
            )
            .bind(room)
            .bind(identity)
            .bind(label)
            .bind(show_last_message)
            .fetch_optional(&mut **db)
            .await?;
            if let Some((renamed, updated)) = changes {
                if renamed { facts.push(Fact::ChatRoomRenamed); }
                if updated { facts.push(Fact::ChatRoomUpdated); }
            }
        }
    }
    Ok(Some(facts))
}
