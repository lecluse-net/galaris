//! Durable closure precedes asking live audio owners to finish teardown.

use serde::Serialize;
use serde_json::json;
use sqlx::{FromRow, PgConnection, PgPool};
use tokio::time::{Duration, sleep, timeout};
use uuid::Uuid;

use crate::{
    app::{
        llm::store::{StoreError, cancel_voice_calls_in},
        services::revoke_contexts_in,
    },
    core::websocket,
};

use super::{history_notice, ownership::audio_stopped};

#[derive(FromRow)]
pub(super) struct Session {
    pub id: Uuid,
    pub agent_id: i32,
}

#[derive(FromRow)]
struct Round {
    id: Uuid,
    room_id: Uuid,
}

pub(super) struct Fenced {
    session_id: Uuid,
    interrupted_round_ids: Vec<Uuid>,
}

#[derive(Serialize)]
pub(super) struct StopResult {
    session_id: Uuid,
    revoked: bool,
    local_audio_stopped: bool,
    audio_stopped: bool,
    interrupted_round_ids: Vec<Uuid>,
}

/// The caller checks and locks its control grant in this same transaction.
/// Resolve the current owner and fence the exact Voice session before locking
/// its rounds, matching admission's session → rounds order.
pub(super) async fn lock_session(
    db: &mut PgConnection,
    actor_id: i32,
    global: bool,
    turn: Uuid,
) -> Result<Option<Session>, sqlx::Error> {
    sqlx::query_as::<_, Session>(
        "SELECT s.id,c.agent_id FROM public.voice_sessions s
         JOIN public.messenger_rooms r ON r.id=s.messenger_room_id
         JOIN public.connections c ON c.id=r.connection_id
         JOIN public.agents a ON a.id=c.agent_id
         WHERE s.id=(SELECT voice_session_id FROM public.conversation_rounds WHERE id=$1)
           AND s.deleted_at IS NULL
           AND ($3 OR (a.user_id=$2 AND a.deleted_at IS NULL))
         FOR UPDATE OF s FOR SHARE OF r,c,a",
    )
    .bind(turn)
    .bind(actor_id)
    .bind(global)
    .fetch_optional(db)
    .await
}

pub(super) async fn fence(
    db: &mut PgConnection,
    actor_id: i32,
    global: bool,
    turn: Uuid,
) -> Result<Option<Fenced>, StoreError> {
    let Some(session) = lock_session(db, actor_id, global, turn).await? else {
        return Ok(None);
    };
    let rounds = sqlx::query_as::<_, Round>(
        "SELECT id,room_id FROM public.conversation_rounds
         WHERE voice_session_id=$1 ORDER BY id FOR UPDATE",
    )
    .bind(session.id)
    .fetch_all(&mut *db)
    .await?;
    if !rounds.iter().any(|round| round.id == turn) {
        return Ok(None);
    }

    let session_changed = sqlx::query(
        "UPDATE public.voice_sessions
         SET status='CANCELLED',finished_at=statement_timestamp(),error=$2,
             updated_at=statement_timestamp(),updated_by=$3
         WHERE id=$1 AND status='ACTIVE'",
    )
    .bind(session.id)
    .bind("Appel fermé par raccrochage forcé administratif.")
    .bind(actor_id)
    .execute(&mut *db)
    .await?
    .rows_affected()
        != 0;
    let contexts: Vec<_> = rounds
        .iter()
        .flat_map(|round| {
            [
                format!("voice:{}:round:{}", session.id, round.id),
                format!("round:{}", round.id),
            ]
        })
        .collect();
    revoke_contexts_in(db, session.agent_id, &contexts).await?;
    let interrupted = sqlx::query_scalar::<_, Uuid>(
        "UPDATE public.conversation_rounds
         SET status='INTERRUPTED',finished_at=statement_timestamp(),interrupted_at=statement_timestamp(),
             last_error=$2,encrypted_checkpoint=NULL,lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL
         WHERE voice_session_id=$1 AND status IN ('FROZEN','CLAIMED','RUNNING','WAITING_APPROVAL')
         RETURNING id",
    )
    .bind(session.id)
    .bind("Traitement audio révoqué par raccrochage forcé administratif.")
    .fetch_all(&mut *db)
    .await?;
    let ids: Vec<_> = rounds.iter().map(|round| round.id).collect();
    cancel_voice_calls_in(db, session.agent_id, session.id, &ids).await?;

    // Opaque invalidations cross the committed PostgreSQL channel.
    let mut retired = Vec::new();
    for round in rounds
        .iter()
        .filter(|round| interrupted.contains(&round.id))
    {
        websocket::notify(
            db,
            "chat.activity",
            Some(&format!("ChatRoom:{}", round.room_id)),
            json!({"room_id": round.room_id, "round_id": round.id}),
        )
        .await?;
        retired.push(round.id);
    }
    if session_changed || !retired.is_empty() {
        history_notice::notify_update(db, session.id).await?;
    }
    Ok(Some(Fenced {
        session_id: session.id,
        interrupted_round_ids: retired,
    }))
}

impl Fenced {
    /// Call only after committing the fence. Owners can need those row locks
    /// to finish, and a live owner must never return a positive stopped signal.
    pub(super) async fn completion(self, pool: &PgPool) -> Result<StopResult, sqlx::Error> {
        // Give the owner its bounded teardown window, like the Python control.
        // A remote worker may still be cleaning up when this window elapses.
        let stopped = timeout(Duration::from_secs(1), async {
            loop {
                if audio_stopped(pool, self.session_id).await? {
                    return Ok::<_, sqlx::Error>(true);
                }
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or(Ok(false))?;
        Ok(StopResult {
            session_id: self.session_id,
            revoked: true,
            local_audio_stopped: stopped,
            audio_stopped: stopped,
            interrupted_round_ids: self.interrupted_round_ids,
        })
    }
}

#[cfg(test)]
mod tests;
