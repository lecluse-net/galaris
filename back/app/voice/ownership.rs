//! PostgreSQL ownership of an admitted audio session, including teardown.

use std::time::Duration;

use blake2::{Blake2b, Digest, digest::consts::U8};
use sqlx::{Connection, PgConnection, PgPool};
use tokio::time::interval;
use uuid::Uuid;

const RECHECK_INTERVAL: Duration = Duration::from_millis(250);

pub(super) async fn probe<T>(
    check: impl Future<Output = T>,
) -> Result<T, tokio::time::error::Elapsed> {
    let seconds = crate::core::settings::db_probe_seconds(
        std::env::var("DB_PROBE_TIMEOUT_SECONDS").ok().as_deref(), 5,
    );
    crate::core::settings::db_probe(seconds, check).await
}

fn lock_key(session: Uuid) -> i64 {
    // Same digest size and signed big-endian wire order as Python hashlib.
    // BLAKE2b-8 is not a truncation of BLAKE2b-512.
    let mut hash = Blake2b::<U8>::new();
    hash.update(b"voice-owner:");
    hash.update(session.as_bytes());
    i64::from_be_bytes(hash.finalize().into())
}

/// Keep this guard alive across every transport and engine finalizer. Its
/// dedicated socket is never returned to a pool while owning a session lock.
pub(crate) struct Ownership {
    connection: PgConnection,
    session: Uuid,
    _transport: crate::core::health::rollout::Permit<'static>,
}

impl Ownership {
    /// For a freshly allocated UUID, take ownership before publishing the
    /// ACTIVE row. Existing sessions must pass the admission check below.
    pub(super) async fn claim_new(pool: &PgPool, session: Uuid) -> Result<Self, sqlx::Error> {
        let transport = crate::core::health::rollout::transport().ok_or(sqlx::Error::PoolClosed)?;
        let connection = probe(async {
            let mut connection = PgConnection::connect_with(&pool.connect_options()).await?;
            sqlx::query("SELECT pg_advisory_lock_shared($1)")
                .bind(lock_key(session))
                .execute(&mut connection)
                .await?;
            Ok::<_, sqlx::Error>(connection)
        }).await.map_err(|_| sqlx::Error::PoolTimedOut)??;
        Ok(Self {
            connection,
            session,
            _transport: transport,
        })
    }

    /// Attempt admission only after acquiring the cross-runtime shared lock.
    /// A concurrent operator can therefore fence the row before a late owner
    /// checks it, or see the lock of an owner who was already admitted.
    #[cfg(test)]
    pub(crate) async fn acquire(pool: &PgPool, session: Uuid) -> Result<Option<Self>, sqlx::Error> {
        let mut guard = Self::claim_new(pool, session).await?;
        if active(&mut guard.connection, session).await? {
            Ok(Some(guard))
        } else {
            Ok(None)
        }
    }

    /// Race this watcher with live engine/transport work. It fails closed on
    /// database loss or timeout, without releasing ownership before cleanup.
    pub(crate) async fn revoked(&mut self) {
        let mut ticks = interval(RECHECK_INTERVAL);
        loop {
            ticks.tick().await;
            if !matches!(
                probe(active(&mut self.connection, self.session)).await,
                Ok(Ok(true)),
            ) {
                return;
            }
        }
    }
}

async fn active(connection: &mut PgConnection, session: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.voice_sessions
         WHERE id=$1 AND status='ACTIVE' AND deleted_at IS NULL)",
    )
    .bind(session)
    .fetch_one(connection)
    .await
}

/// Confirm global teardown only after the durable session fence was committed.
/// Probe first, then read the status and teardown error while exclusivity holds.
/// Reading them before the probe could miss an error the last owner just stored.
pub(crate) async fn audio_stopped(pool: &PgPool, session: Uuid) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let exclusive = try_exclusive(&mut tx, session).await?;
    let stopped = if exclusive {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.voice_sessions
             WHERE id=$1 AND status<>'ACTIVE' AND teardown_error IS NULL)",
        )
        .bind(session)
        .fetch_one(&mut *tx)
        .await?
    } else {
        false
    };
    tx.commit().await?;
    Ok(stopped)
}

pub(super) async fn try_exclusive(
    db: &mut PgConnection,
    session: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
        .bind(lock_key(session))
        .fetch_one(db)
        .await
}

/// Only live transport owners count. An ACTIVE row can survive a crashed
/// worker, and a shared lock can outlive a session during teardown.
async fn live_calls(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    agent: i32,
    requester: i32,
    target: Option<&StopTarget>,
) -> Result<Vec<(Uuid, Uuid, String, String, bool)>, sqlx::Error> {
    let calls = super::listeners::PROTOCOLS.map(|protocol| format!("{protocol}:call:"));
    let outgoing = calls.each_ref().map(|prefix| format!("{prefix}out:"));
    let mut query = sqlx::QueryBuilder::<sqlx::Postgres>::new(
        "SELECT v.id,r.id,coalesce(source.external_id,r.external_id),
           CASE WHEN s.code='chat' THEN 'internal' ELSE split_part(r.external_id,':',1) END,v.status='DIALING'
         FROM public.voice_sessions v
         JOIN public.messenger_rooms r ON r.id=v.messenger_room_id AND r.deleted_at IS NULL
         JOIN public.connections c ON c.id=r.connection_id AND c.active AND c.agent_id=",
    );
    query.push_bind(agent).push("
         JOIN public.services s ON s.id=c.service_id
         LEFT JOIN public.messenger_rooms source ON r.external_id ^@ ANY(").push_bind(outgoing.clone()).push("::text[])
           AND source.id::text=split_part(r.external_id,':',4) AND source.connection_id=c.id AND source.deleted_at IS NULL
         WHERE (v.status='ACTIVE' OR (v.status='DIALING' AND source.id IS NOT NULL))
           AND (NOT r.external_id ^@ ANY(").push_bind(outgoing.clone()).push("::text[]) OR source.id IS NOT NULL)
           AND v.deleted_at IS NULL AND v.finished_at IS NULL
           AND EXISTS (SELECT FROM public.messenger_room_users m JOIN public.messenger_users u ON u.id=m.user_id
             WHERE m.room_id=r.id AND u.service_id=s.id AND u.is_ai AND u.agent_id=c.agent_id AND u.deleted_at IS NULL)
           AND ((s.code='chat' AND v.requester_user_id=").push_bind(requester).push(" AND EXISTS (
             SELECT FROM public.messenger_room_users m JOIN public.messenger_users u ON u.id=m.user_id
             WHERE m.room_id=r.id AND u.service_id=s.id AND NOT u.is_ai AND u.deleted_at IS NULL
               AND (u.galaris_user_id=v.requester_user_id OR (u.galaris_user_id IS NULL AND u.external_id='user:'||v.requester_user_id::text))))
             OR (s.code<>'chat' AND r.conversation_type='audio' AND v.requester_user_id IS NULL
                 AND r.external_id ^@ ANY(").push_bind(calls).push("::text[])))
        ");
    if let Some(target) = target {
        match target {
            StopTarget::Conversation { room, connection } => {
                query
                    .push(" AND r.id=")
                    .push_bind(*room)
                    .push(" AND c.id=")
                    .push_bind(*connection);
            }
            StopTarget::Work {
                connection,
                call,
                room,
            } => {
                if let Some(id) = connection {
                    query.push(" AND c.id=").push_bind(*id);
                }
                if !call.is_empty() {
                    query.push(" AND 'voice-'||v.id::text=").push_bind(call);
                } else if !room.is_empty() {
                    query
                        .push(" AND coalesce(source.external_id,r.external_id)=")
                        .push_bind(room);
                }
            }
        }
    }
    query.push(" ORDER BY v.started_at,v.id FOR SHARE OF r,c,s ");
    query.push(if target.is_some() {
        "FOR UPDATE OF v"
    } else {
        "FOR SHARE OF v"
    });
    let mut calls = query
        .build_query_as::<(Uuid, Uuid, String, String, bool)>()
        .fetch_all(&mut **tx)
        .await?;
    // A pending dial is actionable before a transport owns its lock.
    let keys: Vec<i64> = calls
        .iter()
        .filter(|(_, .., pending)| !*pending)
        .map(|(id, ..)| lock_key(*id))
        .collect();
    if !keys.is_empty() {
        // PostgreSQL exposes the single bigint advisory key as two unsigned
        // halves. objsubid=1 distinguishes it from the two-integer overload.
        let live = sqlx::query_scalar::<_, i64>(
            "SELECT k FROM unnest($1::bigint[]) k WHERE EXISTS (
              SELECT FROM pg_catalog.pg_locks l
              WHERE l.locktype='advisory' AND l.granted AND l.mode='ShareLock' AND l.objsubid=1
                AND l.database=(SELECT oid FROM pg_database WHERE datname=current_database())
                AND l.classid::bigint=((k>>32)&4294967295) AND l.objid::bigint=(k&4294967295))",
        )
        .bind(&keys)
        .fetch_all(&mut **tx)
        .await?
        .into_iter()
        .collect::<std::collections::HashSet<_>>();
        calls.retain(|(id, .., pending)| *pending || live.contains(&lock_key(*id)));
    }
    Ok(calls)
}

pub(crate) async fn list_calls(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    agent: i32,
    requester: i32,
    french: bool,
) -> Result<String, sqlx::Error> {
    let lines = live_calls(tx, agent, requester, None)
        .await?
        .into_iter()
        .map(|(id, _, room, transport, _)| {
            format!(
                "- call_id=voice-{id} room_id={} transport={transport}",
                room.escape_debug()
            )
        })
        .collect::<Vec<_>>();
    Ok(if lines.is_empty() {
        if french {
            "Aucun appel vocal actif."
        } else {
            "There are no active voice calls."
        }
        .into()
    } else {
        lines.join("\n")
    })
}

pub(crate) enum StopTarget {
    Conversation {
        room: Uuid,
        connection: i32,
    },
    Work {
        connection: Option<i32>,
        call: String,
        room: String,
    },
}

pub(crate) async fn stop_calls(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    agent: i32,
    requester: i32,
    target: StopTarget,
    french: bool,
) -> Result<String, crate::app::inference::store::StoreError> {
    let calls = live_calls(tx, agent, requester, Some(&target)).await?;
    let count = calls.len();
    let pending: Vec<_> = calls
        .iter()
        .filter_map(|(id, .., pending)| pending.then_some(*id))
        .collect();
    if !pending.is_empty() {
        sqlx::query(
            "UPDATE public.voice_sessions
             SET status='CANCELLED',finished_at=clock_timestamp(),updated_by=$2
             WHERE id=ANY($1) AND status='DIALING'",
        )
        .bind(&pending)
        .bind(requester)
        .execute(&mut **tx)
        .await?;
        super::history_notice::notify_updates(tx, &pending).await?;
    }
    for (id, room, _, transport, pending) in calls {
        if pending {
            continue;
        }
        if transport == "internal" {
            super::browser::close(tx, id, room, requester, agent, false).await?;
        } else {
            super::hangup::close_locked(
                tx,
                super::hangup::Session {
                    id,
                    agent_id: agent,
                },
                requester,
                None,
                "COMPLETED",
                None,
            )
            .await?;
        }
    }
    let exact = matches!(&target,StopTarget::Work{call,..} if !call.is_empty());
    Ok(match (french, exact, count) {
        (true, true, 0) => "Aucun appel actif avec ce call_id.".into(),
        (false, true, 0) => "No active call has this call_id.".into(),
        (true, true, _) => "Appel vocal arrêté.".into(),
        (false, true, _) => "Voice call stopped.".into(),
        (true, false, 0) => "Aucun appel vocal actif à arrêter.".into(),
        (false, false, 0) => "There is no active voice call to stop.".into(),
        (true, false, n) => format!("{n} appel(s) vocal(aux) arrêté(s)."),
        (false, false, n) => format!("{n} voice call(s) stopped."),
    })
}

#[cfg(test)]
#[path = "tests/ownership/mod.rs"]
mod tests;
