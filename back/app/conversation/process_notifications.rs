//! Terminal Process results belong to the originating conversation. Native
//! Chat's durable send and its acknowledgment can share one transaction.
use crate::{
    app::{
        agent::dialogue::lock_human_dialogue,
        inference::contracts::InferenceError,
        messenger::{
            native_input::lock_target,
            native_reply::{Reply, ReplySource, publish_reply},
        },
    },
    core::authorize,
};
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{FromRow, PgPool, Postgres, Transaction};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod outputs;
#[cfg(test)]
#[path = "tests/process_notifications/mod.rs"]
mod tests;

type Tx<'a> = Transaction<'a, Postgres>;
type Cursor = (DateTime<Utc>, Uuid);
const PAGE: i64 = 16;

pub(crate) async fn serve(pool: PgPool, shutdown: CancellationToken) {
    let mut timer = crate::app::signals::PROCESS_RESULT.clock(Duration::from_secs(1));
    let mut cursor = None;
    let mut retry_page = false;
    loop {
        tokio::select! {biased; _=shutdown.cancelled()=>return, _=timer.tick()=>{}}
        tokio::select! {biased;
            _=shutdown.cancelled()=>return,
            result=scan(&pool,cursor,None)=>match result{
                Ok((next, deferred))=>{
                    retry_page |= deferred;
                    if retry_page || next.is_some() { timer.retry(); }
                    if next.is_none() { retry_page = false; }
                    cursor=next;
                },
                Err(error)=>{timer.retry();tracing::warn!(sqlstate=?error.as_database_error().and_then(|e|e.code()),"Could not scan Chat Process notifications")},
            }
        }
        timer.deadline(sqlx::query_scalar("SELECT min(notification_lease_expires_at)
            FROM public.conversation_process_links WHERE notification_state='SENDING'").fetch_one(&pool).await);
    }
}

async fn scan(
    pool: &PgPool,
    cursor: Option<Cursor>,
    only: Option<Uuid>,
) -> Result<(Option<Cursor>, bool), sqlx::Error> {
    // A previous runtime may have sent a remote message without recording
    // the receipt. Leave these to the existing manual resolution workflow.
    sqlx::query(
        "WITH expired AS (
        SELECT id FROM public.conversation_process_links WHERE notification_state='SENDING'
          AND notification_lease_expires_at<now() AND ($1::uuid IS NULL OR id=$1)
        ORDER BY notification_lease_expires_at,id LIMIT 1 FOR UPDATE SKIP LOCKED)
        UPDATE public.conversation_process_links l SET notification_state='UNKNOWN',
          notification_error='Delivery worker lease expired after dispatch may have started.',
          notification_lease_token=NULL,notification_lease_expires_at=NULL
        FROM expired WHERE l.id=expired.id",
    )
    .bind(only)
    .execute(pool)
    .await?;

    let items:Vec<Cursor>=sqlx::query_as("SELECT l.created_at,l.id FROM public.conversation_process_links l
         JOIN public.process_runs p ON p.id=l.process_run_id AND p.status IN ('success','error','cancelled')
         JOIN public.conversation_rounds r ON r.id=l.round_id
         JOIN public.messenger_rooms room ON room.id=r.room_id
         JOIN public.connections c ON c.id=room.connection_id
         JOIN public.services s ON s.id=c.service_id AND s.code='chat'
         WHERE l.notification_state='PENDING' AND l.notification_message_id IS NULL
          AND l.notification_lease_token IS NULL AND l.notification_lease_expires_at IS NULL
          AND ($1::timestamptz IS NULL OR (l.created_at,l.id)>($1,$2::uuid)) AND ($3::uuid IS NULL OR l.id=$3)
         ORDER BY l.created_at,l.id LIMIT $4")
         .bind(cursor.map(|v|v.0)).bind(cursor.map(|v|v.1)).bind(only).bind(PAGE).fetch_all(pool).await?;
    let mut deferred = false;
    for &(_, id) in &items {
        match publish(pool, id).await {
            Ok(true) | Err(InferenceError::Forbidden) => {}
            Ok(false) => deferred = true,
            Err(_) => {
                deferred = true;
                tracing::warn!(%id,"Chat Process notification deferred");
            }
        }
    }
    // A revoked grant can be restored. Move past blocked rows on the next tick.
    let next = if items.len() == PAGE as usize {
        items.last().copied()
    } else {
        None
    };
    Ok((next, deferred))
}

fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

async fn publish(pool: &PgPool, id: Uuid) -> Result<bool, InferenceError> {
    let mut tx = pool.begin().await.map_err(storage)?;
    let ready = deliver(&mut tx, id).await?;
    tx.commit().await.map_err(storage)?;
    Ok(ready)
}

#[derive(FromRow)]
struct Terminal {
    run_id: Uuid,
    round_id: Uuid,
    anchor: Uuid,
    language: String,
    status: String,
    label: String,
    summary: Option<Value>,
    error: Option<String>,
    output: Option<Value>,
    typed: bool,
}

async fn deliver(tx: &mut Tx<'_>, id: Uuid) -> Result<bool, InferenceError> {
    let Some((room,user))=sqlx::query_as::<_,(Uuid,i32)>(
        "SELECT r.room_id,r.requester_user_id FROM public.conversation_process_links l
         JOIN public.conversation_rounds r ON r.id=l.round_id WHERE l.id=$1 AND l.notification_state='PENDING'
           AND r.room_id IS NOT NULL AND r.requester_user_id IS NOT NULL")
        .bind(id).fetch_optional(&mut **tx).await.map_err(storage)? else{return Ok(true)};
    if !crate::app::messenger::native_reply::try_notification_room(tx, room).await.map_err(storage)? {
        return Ok(false);
    }
    // Chat admissions lock rooms before their source records. Resolve the
    // authenticated input again after acquiring the live membership locks.
    let target = lock_target(tx, room, user)
        .await?
        .ok_or(InferenceError::Forbidden)?;
    let Some(run) =
        sqlx::query_as::<_, Terminal>(include_str!("process_notifications/terminal.sql"))
            .bind(id)
            .bind(room)
            .bind(user)
            .bind(target.agent_id)
            .bind(target.connection_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(storage)?
    else {
        return Ok(true);
    };
    if !authorize::lock_any(tx, user, None, &["CHAT_SEND"])
        .await
        .map_err(storage)?
        || !lock_human_dialogue(tx, target.agent_id, user)
            .await
            .map_err(storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    let (text, resources) = outputs::present(tx, &run, room, target.agent_id, user).await?;
    let message = publish_reply(
        tx,
        Reply {
            room_id: room,
            agent_id: target.agent_id,
            anchor_id: run.anchor,
            text: &text,
            source: ReplySource::Process {
                link_id: id,
                round_id: run.round_id,
                run_id: run.run_id,
                resources: &resources,
            },
        },
    )
    .await?;
    let updated=sqlx::query("UPDATE public.conversation_process_links SET notification_state='DELIVERED',
        notification_attempt_count=notification_attempt_count+1,notification_message_id=$2,notification_error=NULL
        WHERE id=$1 AND notification_state='PENDING' AND notification_message_id IS NULL
          AND notification_lease_token IS NULL AND notification_lease_expires_at IS NULL")
        .bind(id).bind(message).execute(&mut **tx).await.map_err(storage)?;
    if updated.rows_affected() != 1 {
        return Err(InferenceError::Storage);
    }
    Ok(true)
}
