//! Durable round associations. Each consumer still checks its own authority.
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

/// Voice holds the session lock until it has revoked each round's contexts.
/// This set must cover the whole session, including rooms from older releases.
pub(crate) async fn lock_voice_rounds(
    db: &mut PgConnection,
    session: Uuid,
) -> Result<Vec<(Uuid, Uuid)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id,room_id FROM public.conversation_rounds
         WHERE voice_session_id=$1 ORDER BY id FOR UPDATE",
    )
    .bind(session)
    .fetch_all(db)
    .await
}

/// Called after runtime revocation. Keep completed attempts immutable and
/// retain a checkpoint only for an ordinary disconnect after an effect.
pub(crate) async fn interrupt_voice_rounds(
    db: &mut PgConnection,
    session: Uuid,
    administrative: bool,
) -> Result<std::collections::HashSet<Uuid>, sqlx::Error> {
    let ids = sqlx::query_scalar::<_, Uuid>(
        "WITH interrupted AS (
           UPDATE public.conversation_rounds
           SET status='INTERRUPTED',finished_at=statement_timestamp(),interrupted_at=statement_timestamp(),
               last_error=$2,encrypted_checkpoint=CASE WHEN $3 AND effect_started THEN encrypted_checkpoint END,
               lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL
           WHERE voice_session_id=$1 AND status IN ('FROZEN','CLAIMED','RUNNING','WAITING_APPROVAL')
           RETURNING id
         ), attempts AS (
           UPDATE public.conversation_round_attempts
           SET status='INTERRUPTED',finished_at=statement_timestamp()
           WHERE round_id IN (SELECT id FROM interrupted) AND finished_at IS NULL
             AND status IN ('FROZEN','CLAIMED','RUNNING','WAITING_APPROVAL')
         )
         SELECT id FROM interrupted",
    )
    .bind(session)
    .bind(if administrative {
        "Traitement audio révoqué par raccrochage forcé administratif."
    } else {
        "The voice session has ended."
    })
    .bind(!administrative)
    .fetch_all(db)
    .await?;
    Ok(ids.into_iter().collect())
}

/// Pin the originating contact and topic before Memory checks that the
/// contact still matches the requester and serves a private resource.
pub(crate) async fn memory_scope(
    db: &mut PgConnection,
    agent: i32,
    id: Uuid,
    user: i32,
    deep: bool,
) -> Result<Option<(Option<Uuid>, Option<Uuid>)>, sqlx::Error> {
    let source = if deep {
        "SELECT m.contact_memory_item_id,
             CASE WHEN m.topic_overridden THEN m.topic_id ELSE coalesce(r.topic_id,m.topic_id) END
         FROM public.deep_submissions d
         JOIN public.deep_sessions s ON s.id=d.session_id
         JOIN public.messenger_messages m ON m.id=d.message_id AND m.messenger_room_id=s.room_id
         JOIN public.messenger_rooms r ON r.id=s.room_id AND r.deleted_at IS NULL
         WHERE d.id=$1 AND s.agent_id=$2 AND s.requester_user_id=$3
           AND m.requester_user_id=$3 AND NOT d.stop_requested AND s.closed_at IS NULL AND m.deleted_at IS NULL
           AND m.direction='inbound' AND m.platform='internal'
           AND m.contact_memory_item_id IS NOT NULL FOR SHARE OF d,s,m,r"
    } else {
        "SELECT r.contact_memory_item_id,r.topic_id FROM public.conversation_rounds r
         JOIN public.messenger_rooms room ON room.id=r.room_id AND room.deleted_at IS NULL
         JOIN public.connections c ON c.id=room.connection_id AND c.active AND c.agent_id=$2
         WHERE r.id=$1 AND r.requester_user_id=$3 AND NOT r.contact_authorization_pending
           AND room.kind='direct' AND room.conversation_type='text' FOR SHARE OF r,room,c"
    };
    sqlx::query_as(source)
        .bind(id)
        .bind(agent)
        .bind(user)
        .fetch_optional(db)
        .await
}

/// Freeze the only unconsumed human input while Process checks the
/// workflow revision and the preparation bound to this round.
pub(crate) async fn lock_preparation_input(
    db: &mut PgConnection,
    room: Uuid,
    round: Uuid,
    user: i32,
) -> Result<Option<(Uuid, String, String, Value)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT m.id,u.external_id,m.text,coalesce(m.metadata->'resource_uris','[]'::jsonb)
         FROM public.conversation_round_messages l
         JOIN public.messenger_messages m ON m.id=l.message_id AND m.messenger_room_id=$1
         JOIN public.messenger_users u ON u.id=m.sender_messenger_user_id AND u.id=m.messenger_user_id
         WHERE l.round_id=$2 AND l.role='input' AND m.direction='inbound' AND m.deleted_at IS NULL
         AND m.requester_user_id=$3 AND m.created_by=$3 AND m.platform='internal' AND m.status='admitted'
         AND u.service_id=m.service_id AND NOT u.is_ai AND u.galaris_user_id=$3 AND u.deleted_at IS NULL
         AND l.consumed_at IS NULL
         AND (length(trim(m.text)) > 0 OR (m.metadata ? 'rust_chat_file'
            AND EXISTS (SELECT FROM public.messenger_message_files f WHERE f.message_id=m.id)))
         AND (SELECT count(*) FROM public.conversation_round_messages WHERE round_id=$2 AND role='input')=1
         AND NOT EXISTS(SELECT FROM public.messenger_interactions i WHERE i.room_id IN ($1::uuid::text,m.room_id)
         AND i.kind='process_human_activity' AND i.status='PENDING' AND (i.expires_at IS NULL OR i.expires_at>clock_timestamp()))
         AND NOT EXISTS(SELECT FROM public.messenger_messages n WHERE n.messenger_room_id=$1
         AND n.direction='inbound' AND n.deleted_at IS NULL AND n.journal_position>m.journal_position)
         FOR SHARE OF l,m,u",
    )
    .bind(room)
    .bind(round)
    .bind(user)
    .fetch_optional(db)
    .await
}

/// Replace just one workflow's preparation if its frozen predecessor still
/// matches.
pub(crate) async fn save_preparation(
    db: &mut PgConnection,
    round: Uuid,
    room: Uuid,
    requester: i32,
    workflow: &str,
    prior: &Value,
    dossier: &Value,
) -> Result<bool, sqlx::Error> {
    let written = sqlx::query(
        "UPDATE public.conversation_rounds
         SET process_preparations=coalesce(process_preparations,'{}'::jsonb)||jsonb_build_object($2::text,$3::jsonb)
         WHERE id=$1 AND room_id=$4 AND requester_user_id=$5
           AND coalesce(process_preparations->$2::text,'null'::jsonb)=$6",
    )
    .bind(round)
    .bind(workflow)
    .bind(dossier)
    .bind(room)
    .bind(requester)
    .bind(prior)
    .execute(db)
    .await?;
    Ok(written.rows_affected() == 1)
}

pub(crate) async fn link_process(
    db: &mut PgConnection,
    round: Uuid,
    run: Uuid,
    action: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.conversation_process_links(id,round_id,process_run_id,action_key)
         VALUES(gen_random_uuid(),$1,$2,$3)",
    )
    .bind(round)
    .bind(run)
    .bind(action)
    .execute(db)
    .await?;
    Ok(())
}

pub(crate) async fn replace_contact_reference(
    db: &mut PgConnection,
    from: Uuid,
    to: Option<Uuid>,
) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query(
        "UPDATE public.conversation_rounds SET contact_memory_item_id=$2 WHERE contact_memory_item_id=$1",
    )
    .bind(from)
    .bind(to)
    .execute(db)
    .await?
    .rows_affected())
}

/// A delayed classification may only follow the last input, and never
/// replace a topic chosen by the user or a later classifier.
pub(crate) async fn apply_live_topic(
    db: &mut PgConnection,
    message: Uuid,
    agent: i32,
    requester: i32,
    topic: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    // Work execution locks the Work before reading its round and input
    // FOR SHARE. Keep those reads compatible until we own the Work rows.
    let rounds = sqlx::query_scalar::<_, Uuid>(
        "SELECT r.id FROM public.conversation_rounds r
         JOIN public.conversation_round_messages m ON m.round_id=r.id
         WHERE m.role='input' AND m.message_id=$1 AND r.topic_id IS NULL
           AND NOT EXISTS(SELECT FROM public.conversation_round_messages newer
             WHERE newer.round_id=r.id AND newer.role='input' AND newer.sequence>m.sequence)
         ORDER BY r.id FOR SHARE OF r",
    )
    .bind(message)
    .fetch_all(&mut *db)
    .await?;
    #[cfg(test)]
    crate::bind_domain_adapters();
    super::super::LINKED_WORK_TOPIC.emit((db, message, &rounds, agent, requester, topic))
        .await.map_err(|error| sqlx::Error::Protocol(error.to_string()))??;
    if !rounds.is_empty() {
        sqlx::query("UPDATE public.conversation_rounds SET topic_id=$2 WHERE id=ANY($1)")
            .bind(&rounds)
            .bind(topic)
            .execute(db)
            .await?;
    }
    Ok(rounds)
}

/// The caller checks the affected count and rolls the entire transfer back
/// if a selected round has moved, changed owner or no longer exists.
pub(crate) async fn move_topic_items(
    db: &mut PgConnection,
    source: Uuid,
    target: Uuid,
    agent: i32,
    ids: &[Uuid],
    voice: bool,
) -> Result<u64, sqlx::Error> {
    if ids.is_empty() {
        return Ok(0);
    }
    Ok(sqlx::query(
        "UPDATE public.conversation_rounds SET topic_id=$2
         WHERE topic_id=$1 AND id=ANY($3) AND room_id IN (
             SELECT r.id FROM public.messenger_rooms r
             JOIN public.connections c ON c.id=r.connection_id
             WHERE r.deleted_at IS NULL AND c.active AND c.agent_id=$4
         ) AND (voice_session_id IS NOT NULL)=$5",
    )
    .bind(source)
    .bind(target)
    .bind(ids)
    .bind(agent)
    .bind(voice)
    .execute(db)
    .await?
    .rows_affected())
}

pub(crate) async fn reassign_retired_topic(
    db: &mut PgConnection,
    source: Uuid,
    replacement: Option<Uuid>,
) -> Result<u64, sqlx::Error> {
    Ok(
        sqlx::query("UPDATE public.conversation_rounds SET topic_id=$2 WHERE topic_id=$1")
            .bind(source)
            .bind(replacement)
            .execute(db)
            .await?
            .rows_affected(),
    )
}

/// A missing or no longer eligible source differs from a round without a
/// human requester. Neither case may inherit the agent's technical account.
pub(crate) async fn round_requester(
    db: &mut PgConnection,
    source: Uuid,
    agent: i32,
) -> Result<Option<Option<i32>>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT r.requester_user_id FROM public.conversation_rounds r
         JOIN public.messenger_rooms room ON room.id=r.room_id AND room.deleted_at IS NULL
         JOIN public.connections c ON c.id=room.connection_id
         WHERE r.id=$1 AND c.agent_id=$2 AND NOT r.contact_authorization_pending",
    )
    .bind(source)
    .bind(agent)
    .fetch_optional(db)
    .await
}

pub(crate) async fn message_rounds(
    db: &mut PgConnection,
    message: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT round_id FROM public.conversation_round_messages WHERE message_id=$1",
    )
    .bind(message)
    .fetch_all(db)
    .await
}

pub(crate) async fn voice_rounds(
    db: &mut PgConnection,
    session: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT id FROM public.conversation_rounds WHERE voice_session_id=$1",
    )
    .bind(session)
    .fetch_all(db)
    .await
}

/// Keep first occurrence order even when several Works point to one round.
pub(crate) async fn work_rounds(
    db: &mut PgConnection,
    ids: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        "SELECT l.round_id FROM unnest($1::uuid[]) WITH ORDINALITY AS w(id,idx)
         CROSS JOIN LATERAL (
             SELECT round_id FROM public.conversation_work_links
             WHERE work_id=w.id ORDER BY round_id
         ) l GROUP BY l.round_id ORDER BY min(w.idx),l.round_id",
    )
    .bind(ids)
    .fetch_all(db)
    .await
}

/// Keep one row per requested id, including missing and unlinked rounds.
pub(crate) async fn round_sources(
    db: &mut PgConnection,
    ids: &[Uuid],
) -> Result<Vec<(Option<Uuid>, Vec<Uuid>)>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT r.source_round_id,
                ARRAY(SELECT message_id FROM public.conversation_round_messages
                      WHERE round_id=input.id ORDER BY sequence)
         FROM unnest($1::uuid[]) WITH ORDINALITY AS input(id,idx)
         LEFT JOIN public.conversation_rounds r ON r.id=input.id ORDER BY input.idx",
    )
    .bind(ids)
    .fetch_all(db)
    .await
}

use crate::app::process::capabilities::{LINK, PREPARE, Preparation, SAVE};

pub(crate) fn subscribe_to_process() {
    use crate::app::process::capabilities::{PENDING_NOTIFICATIONS, ROOM_RUNS};
    ROOM_RUNS.subscribe(|(db, room, user)| Box::pin(async move {
        sqlx::query_scalar("SELECT DISTINCT l.process_run_id FROM public.conversation_process_links l
            JOIN public.conversation_rounds b ON b.id=l.round_id
            WHERE b.room_id=$1 AND b.requester_user_id=$2").bind(room).bind(user).fetch_all(db).await
    })).expect("unique room run responder");
    PENDING_NOTIFICATIONS.subscribe(|(db, runs)| Box::pin(async move {
        sqlx::query_scalar("SELECT DISTINCT process_run_id FROM public.conversation_process_links
            WHERE process_run_id=ANY($1) AND notification_state NOT IN ('DELIVERED','SKIPPED')")
            .bind(runs).fetch_all(db).await
    })).expect("unique notification retention responder");
    use crate::app::process::capabilities::{LINKED_RUNS, DOSSIER_LINK};
    LINKED_RUNS.subscribe(|(db, rounds)| Box::pin(async move {
        sqlx::query_scalar("SELECT DISTINCT process_run_id FROM public.conversation_process_links
            WHERE round_id=ANY($1)").bind(rounds).fetch_all(db).await
    })).expect("unique linked run responder");
    DOSSIER_LINK.subscribe(|(db, run, origin, round)| Box::pin(async move {
        sqlx::query_scalar("SELECT
            EXISTS(SELECT FROM public.conversation_process_links WHERE round_id=$2 AND process_run_id=$1)
            AND NOT EXISTS(SELECT FROM public.conversation_process_links WHERE round_id=$3 AND process_run_id<>$1)")
            .bind(run).bind(origin).bind(round).fetch_one(db).await
    })).expect("unique dossier link responder");
    PREPARE.subscribe(|(db, room, round, agent, user, workflow)| {
        Box::pin(prepare(db, room, round, agent, user, workflow))
    }).expect("unique conversation input responder");
    SAVE.subscribe(|(db, save)| Box::pin(save_preparation(
        db, save.origin, save.room, save.user, save.workflow, save.prior, save.dossier,
    ))).expect("unique conversation save responder");
    LINK.subscribe(|(db, origin, run, definition)| Box::pin(async move {
        link_process(db, origin, run, &format!("input-preparation:{definition}")).await
    })).expect("unique conversation link responder");
}

async fn prepare(
    db: &mut PgConnection, room: Uuid, round: Uuid, agent: i32, user: i32, workflow: &str,
) -> Result<Option<Preparation>, sqlx::Error> {
    let Some((id, participant, message, attached)) =
        lock_preparation_input(db, room, round, user).await? else {
            return Ok(None);
        };
    let scope = serde_json::json!([room, agent, user, participant]);
    let (origin,prior)=sqlx::query_as::<_,(Uuid,Value)>("SELECT id,process_preparations->$3::text FROM public.conversation_rounds
 WHERE room_id=$1 AND requester_user_id=$2 AND process_preparations->$3::text->'native_scope'=$4
 AND (process_preparations->$3::text->>'run_id' IS NULL OR EXISTS(
   SELECT FROM public.process_runs r WHERE r.id::text=process_preparations->$3::text->>'run_id' AND r.deleted_at IS NULL
   AND (r.status='waiting' OR process_preparations->$3::text->'last_round'=to_jsonb($5::uuid))))
 AND (process_preparations->$3::text->>'status' IN ('ready','collecting') OR process_preparations->$3::text->'last_round'=to_jsonb($5::uuid))
 ORDER BY created_at DESC,id DESC LIMIT 1 FOR SHARE")
 .bind(room).bind(user).bind(workflow).bind(&scope).bind(round).fetch_optional(db).await?.unwrap_or((round,Value::Null));
    Ok(Some(Preparation { id, message, attached, scope, origin, prior }))
}
