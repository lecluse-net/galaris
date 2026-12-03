//! Freshness and presentation receipt for a standard internal text round.
//! The Document owner authorizes the source through a caller-supplied port.

use std::{future::Future, pin::Pin};

use galaris_database::{Error, PgConnection, Postgres, Transaction, query, query_scalar};
use galaris_messenger::{
    standalone_room_read::native_chat_globally_enabled, standalone_room_write::lock_target,
};
use serde::Serialize;

use crate::scheduler_storage::pending_successor;

type Tx<'a> = Transaction<'a, Postgres>;
type Authorization<'a> = Pin<Box<dyn Future<Output = Result<bool, Error>> + Send + 'a>>;

/// This scope comes from the claimed conversation, never from tool arguments.
pub struct Round<'a> {
    pub id: &'a str,
    pub room: &'a str,
    pub lease: &'a str,
    pub requester: i32,
    pub agent: i32,
    pub chat_connection: i32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Rejection {
    WrongRoom,
    Stale,
    AccessDenied,
}

#[derive(Serialize)]
pub struct Requested {
    pub status: &'static str,
    pub uri: String,
    pub room_id: String,
}

#[derive(Serialize)]
pub struct Display {
    pub room_id: String,
    pub document_id: String,
}

/// Stage the room wakeup in the same commit as the freshness marker. A
/// caller resuming tool execution must commit its own continuation receipt
/// in this transaction as well. This receipt never claims a viewer saw it.
/// The caller enters with the source owner's sharing fence before taking
/// the room and round locks here.
pub async fn present(
    tx: &mut Tx<'_>,
    round: &Round<'_>,
    document: &str,
    authorize: impl for<'a, 'db> FnOnce(&'a mut Tx<'db>, i32, &'a str) -> Authorization<'a>,
) -> Result<Result<Requested, Rejection>, Error> {
    let Some(target) = lock_target(tx, round.requester, round.room).await? else {
        return Ok(Err(Rejection::WrongRoom));
    };
    if target.agent != round.agent
        || target.connection != round.chat_connection
        || !target.active
        || !native_chat_globally_enabled(tx).await?
    {
        return Ok(Err(Rejection::WrongRoom));
    }

    // Admission also locks the canonical room before the round. The lease
    // and pending-successor decision therefore cannot be overtaken by a new
    // input while the presentation transaction is being committed.
    let locked: Option<bool> = query_scalar(
        "SELECT true FROM public.conversation_rounds
         WHERE id=$1::text::uuid AND room_id=$2::text::uuid AND requester_user_id=$3
           AND lease_token=$4::text::uuid AND status='RUNNING' AND driver_code='internal'
           AND voice_session_id IS NULL AND contact_permission_key IS NULL AND NOT response_only
           AND lease_expires_at>clock_timestamp() AND coalesce(control_action,'') NOT IN ('pause','stop','respond')
         FOR NO KEY UPDATE",
    ).bind(round.id).bind(round.room).bind(round.requester).bind(round.lease)
        .fetch_optional(&mut **tx).await?;
    if locked != Some(true) || pending_successor(tx, round.id, round.room).await?.is_some() {
        return Ok(Err(Rejection::Stale));
    }
    if !authorize(tx, round.agent, document).await? {
        return Ok(Err(Rejection::AccessDenied));
    }
    let marked: Option<bool> = query_scalar(
        "UPDATE public.conversation_rounds SET effect_started=true,
           effect_started_at=coalesce(effect_started_at,clock_timestamp())
         WHERE id=$1::text::uuid AND lease_token=$2::text::uuid
           AND lease_expires_at>clock_timestamp() RETURNING true",
    )
    .bind(round.id)
    .bind(round.lease)
    .fetch_optional(&mut **tx)
    .await?;
    if marked != Some(true) {
        return Ok(Err(Rejection::Stale));
    }
    query("SELECT pg_catalog.pg_notify('galaris_chat_commit',format('document-show:%s:%s:%s',$1::text::uuid,$2::text::uuid,$3::text::uuid))")
        .bind(round.room).bind(round.id).bind(document).execute(&mut **tx).await?;
    Ok(Ok(Requested {
        status: "requested",
        uri: format!("document://{document}"),
        room_id: round.room.to_owned(),
    }))
}

/// The transport need not see the lease or any Document ownership metadata.
/// A NOTIFY is not a room/ACL grant. The socket independently reauthorizes
/// the joined recipient and uses this to confirm the committed context.
pub async fn committed_room(db: &mut PgConnection, room: &str, round: &str) -> Result<bool, Error> {
    query_scalar(
        "SELECT EXISTS(SELECT FROM public.conversation_rounds r
            JOIN public.messenger_rooms m ON m.id=r.room_id
            JOIN public.connections c ON c.id=m.connection_id AND c.active
            JOIN public.services s ON s.id=c.service_id AND s.code='chat'
            WHERE r.id=$2::text::uuid AND m.id=$1::text::uuid AND m.deleted_at IS NULL
              AND m.kind='direct' AND m.conversation_type='text' AND r.driver_code='internal'
              AND r.effect_started AND r.voice_session_id IS NULL AND NOT r.response_only)",
    )
    .bind(room)
    .bind(round)
    .fetch_one(db)
    .await
}

/// Prepare the exact identified display envelope for the transport. The
/// transport separately checks current room/Socket audience membership.
pub async fn project_committed(
    db: &mut PgConnection,
    payload: &str,
) -> Result<Option<Display>, Error> {
    let fields = payload.split(':').collect::<Vec<_>>();
    let ["document-show", room, round, document] = fields.as_slice() else {
        return Ok(None);
    };
    if ![room, round, document]
        .into_iter()
        .all(|id| canonical_uuid(id))
        || !committed_room(db, room, round).await?
    {
        return Ok(None);
    }
    Ok(Some(Display {
        room_id: (*room).to_owned(),
        document_id: (*document).to_owned(),
    }))
}

fn canonical_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, ch)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                ch == b'-'
            } else {
                ch.is_ascii_digit() || matches!(ch, b'a'..=b'f')
            }
        })
}
