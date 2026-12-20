//! Durable Voice cancellation and idempotent round removal. Python and Rust
//! owners hold the same shared advisory lock until their finalizers complete.

use sqlx::{PgConnection, PgPool};
use tokio::time::Duration;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::app::{conversation::delete_round_in, services::revoke_contexts_in};

use super::{hangup, history_notice, ownership};

pub(super) enum Request {
    Hidden,
    Absent,
    Pending,
}

/// The caller holds the control privilege lock. Acquire the session before
/// the turn, just like admission. A retry never changes the original agent.
pub(super) async fn request(
    db: &mut PgConnection,
    actor: i32,
    global: bool,
    turn: Uuid,
) -> Result<Request, sqlx::Error> {
    let session = hangup::lock_session(db, actor, global, turn).await?;
    let existing: Option<(bool, bool)> = sqlx::query_as(
        "SELECT $3 OR (a.deleted_at IS NULL AND a.user_id=$2), d.status='COMPLETED'
         FROM public.voice_turn_deletions d JOIN public.agents a ON a.id=d.agent_id
         WHERE d.id=$1",
    )
    .bind(turn)
    .bind(actor)
    .bind(global)
    .fetch_optional(&mut *db)
    .await?;
    if let Some((allowed, complete)) = existing {
        return Ok(match (allowed, complete) {
            (false, _) => Request::Hidden,
            (true, true) => Request::Absent,
            (true, false) => Request::Pending,
        });
    }
    let Some(session) = session else {
        // Missing and text-only rounds are no-ops, as in the Python router.
        let hidden: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.conversation_rounds
             WHERE id=$1 AND voice_session_id IS NOT NULL)",
        )
        .bind(turn)
        .fetch_one(db)
        .await?;
        return Ok(if hidden {
            Request::Hidden
        } else {
            Request::Absent
        });
    };
    let changed = sqlx::query(
        "WITH cancelled AS (
           UPDATE public.conversation_rounds
           SET status='CANCELLED',encrypted_checkpoint=NULL,lease_token=NULL,
               lease_owner=NULL,lease_expires_at=NULL
           WHERE id=$1 AND voice_session_id=$2 RETURNING id,voice_session_id
         )
         INSERT INTO public.voice_turn_deletions(id,session_id,agent_id,status,requested_at)
         SELECT id,voice_session_id,$3,'PENDING',statement_timestamp() FROM cancelled",
    )
    .bind(turn)
    .bind(session.id)
    .bind(session.agent_id)
    .execute(&mut *db)
    .await?;
    if changed.rows_affected() == 0 {
        return Ok(Request::Absent);
    }
    revoke_contexts_in(
        db,
        session.agent_id,
        &[
            format!("voice:{}:round:{turn}", session.id),
            format!("round:{turn}"),
        ],
    )
    .await?;
    sqlx::query(
        "UPDATE public.voice_sessions SET status='CANCELLED',finished_at=statement_timestamp(),
             updated_at=statement_timestamp(),updated_by=$2,
             error='Appel fermé par la suppression administrative d’un tour audio.'
         WHERE id=$1 AND status='ACTIVE'",
    )
    .bind(session.id)
    .bind(actor)
    .execute(&mut *db)
    .await?;
    crate::core::websocket::notify(db, "voice.cleanup", None, serde_json::Value::Null).await?;
    history_notice::notify_update(db, session.id).await?;
    Ok(Request::Pending)
}

/// Never wait for an audio owner under a row lock. If a Python worker already
/// holds this request, the HTTP caller can return its last committed status.
pub(super) async fn process(pool: &PgPool, turn: Uuid) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let session: Option<Uuid> = sqlx::query_scalar(
        "SELECT session_id FROM public.voice_turn_deletions
         WHERE id=$1 AND status='PENDING' FOR UPDATE SKIP LOCKED",
    )
    .bind(turn)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(session) = session else {
        return Ok(());
    };
    let error = if ownership::try_exclusive(&mut tx, session).await? {
        // Read teardown_error only after the last owner has left.
        let (active, failure): (bool, Option<String>) = sqlx::query_as(
            "SELECT status='ACTIVE', teardown_error FROM public.voice_sessions
             WHERE id=$1 FOR SHARE",
        )
        .bind(session)
        .fetch_one(&mut *tx)
        .await?;
        if active {
            Some("La révocation durable de l’appel doit être confirmée.".to_owned())
        } else {
            failure.map(|cause| format!("Fermeture du transport échouée : {cause}"))
        }
    } else {
        Some("Un worker audio termine encore son nettoyage.".to_owned())
    };
    if let Some(error) = error {
        sqlx::query(
            "UPDATE public.voice_turn_deletions SET last_error=$2
             WHERE id=$1 AND last_error IS DISTINCT FROM $2",
        )
        .bind(turn)
        .bind(error)
        .execute(&mut *tx)
        .await?;
    } else {
        // A previous Python worker may have committed the physical removal
        // before marking the request complete. Never remove a different round.
        let found: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM public.conversation_rounds
             WHERE id=$1 AND voice_session_id=$2 FOR UPDATE",
        )
        .bind(turn)
        .bind(session)
        .fetch_optional(&mut *tx)
        .await?;
        if found.is_some() {
            delete_round_in(&mut tx, turn).await?;
        }
        sqlx::query(
            "UPDATE public.voice_turn_deletions SET status='COMPLETED',
             completed_at=statement_timestamp(),last_error=NULL WHERE id=$1",
        )
        .bind(turn)
        .execute(&mut *tx)
        .await?;
        history_notice::notify_update(&mut tx, session).await?;
    }
    tx.commit().await
}

/// Standalone recovery. In coexistence the existing Python job consumes the
/// same journal. Rotate batches so stalled transports cannot starve later turns.
pub(crate) async fn resume_deletions(pool: PgPool, shutdown: CancellationToken) {
    let mut cursor: Option<Uuid> = None;
    let mut timer = crate::app::signals::VOICE_DELETE.clock(Duration::from_secs(2));
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = timer.tick() => {}
        }
        let batch = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM public.voice_turn_deletions
             WHERE status='PENDING' AND ($1::uuid IS NULL OR id>$1)
             ORDER BY id LIMIT 50",
        )
        .bind(cursor)
        .fetch_all(&pool)
        .await;
        match batch {
            Ok(ids) => {
                // A wrapped cursor needs another pass, including after an exact batch.
                if !ids.is_empty() || cursor.is_some() {
                    timer.retry();
                }
                cursor = if ids.len() == 50 {
                    ids.last().copied()
                } else {
                    None
                };
                for id in ids {
                    if shutdown.is_cancelled() {
                        return;
                    }
                    if let Err(error) = process(&pool, id).await {
                        tracing::warn!(%error, "Could not finish Voice turn deletion");
                    }
                }
            }
            Err(error) => {
                timer.retry();
                tracing::warn!(%error, "Could not read Voice deletion journal");
            }
        }
    }
}
