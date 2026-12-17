//! Browser audio belongs to one human member of an existing direct Chat room.
//! PostgreSQL fences concurrent starts and outlives the process-local transport.
use axum::http::{HeaderMap, StatusCode};
use serde_json::json;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use tokio::time::{Duration, sleep, timeout};
use uuid::Uuid;

use super::{
    hangup, history_notice,
    ownership::{self, Ownership},
};
use crate::{
    app::{
        llm::store::StoreError,
        messenger::{native_history::direct_room_agent, native_input},
    },
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
        websocket,
    },
};

pub(crate) mod profile;

pub(crate) struct Session {
    pub id: Uuid,
    pub call_id: String,
    pub started_at: f64,
    pub room: Uuid,
    pub user: i32,
    pub agent: i32,
    pub(crate) connection: i32,
    pub(crate) external: String,
    actor: Actor,
    owner: Ownership,
    state: AppState,
    finalized: bool,
}

const CALL: &[&str] = &["CHAT_CALL"];

async fn authorize_room(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
    room: Uuid,
    starting: bool,
    state: &AppState,
) -> Result<(i32, i32, String), ApiError> {
    actor.lock_grant(db, headers, CALL).await?;
    if !native_input::channel_enabled(db).await? {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Chat is disabled.",
        ));
    }
    if starting {
        // Serialize before taking the shared locks used by the status route.
        sqlx::query("SELECT id FROM public.messenger_rooms WHERE id=$1 FOR NO KEY UPDATE")
            .bind(room)
            .fetch_optional(&mut **db)
            .await?
            .ok_or_else(missing)?;
    }
    // Use the status route's membership check, including legacy identities
    // whose external user key predates the galaris_user_id foreign key.
    let agent = direct_room_agent(db, room, actor.user.id)
        .await?
        .ok_or_else(missing)?;
    let (connection, external) = channel(db, room).await?.ok_or_else(missing)?;
    if !profile::available(db, agent, state.encryption.as_deref()).await? {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Agent voice calling is not configured.",
        ));
    }
    Ok((agent, connection, external))
}

pub(crate) async fn channel(
    db: &mut Transaction<'_, Postgres>,
    room: Uuid,
) -> Result<Option<(i32, String)>, sqlx::Error> {
    let Some((connection, service, external)) = sqlx::query_as::<_, (i32, i32, String)>(
        "SELECT c.id,c.service_id,r.external_id FROM public.messenger_rooms r
         JOIN public.connections c ON c.id=r.connection_id AND c.active
         WHERE r.id=$1 AND c.agent_id=(
           SELECT min(u.agent_id) FROM public.messenger_room_users m
           JOIN public.messenger_users u ON u.id=m.user_id AND u.is_ai AND u.deleted_at IS NULL
           WHERE m.room_id=r.id HAVING count(*)=1
         )",
    )
    .bind(room)
    .fetch_optional(&mut **db)
    .await?
    else {
        return Ok(None);
    };
    if !native_input::connection_channel_enabled(db, service, connection).await? {
        return Ok(None);
    }
    Ok(Some((connection, external)))
}

fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Chat room unavailable.")
}

async fn notify(
    db: &mut PgConnection,
    room: Uuid,
    id: Uuid,
    status: &str,
) -> Result<(), sqlx::Error> {
    websocket::notify(
        db,
        "chat.call",
        Some(&format!("ChatRoom:{room}")),
        json!({"room_id":room,"call_id":format!("voice-{id}"),"status":status}),
    )
    .await
}

pub(crate) async fn start(
    state: &AppState,
    actor: Actor,
    headers: &HeaderMap,
    room: Uuid,
) -> Result<Session, ApiError> {
    authorize::require_any(&state.pool, &actor, headers, CALL).await?;
    let id = Uuid::new_v4();
    // Take the dedicated advisory lock before exposing ACTIVE. A concurrent
    // restart may only reclaim a session after every live owner has gone.
    let owner = Ownership::claim_new(&state.pool, id).await?;
    let mut db = state.pool.begin().await?;
    let (agent, connection, external) =
        authorize_room(&mut db, &actor, headers, room, true, state).await?;
    let user = actor.user.id;
    let active:Vec<(Uuid,bool)>=sqlx::query_as(
        "SELECT id,coalesce(created_by=$2 AND requester_user_id=$2,false) FROM public.voice_sessions
         WHERE messenger_room_id=$1 AND status='ACTIVE' AND deleted_at IS NULL ORDER BY id FOR UPDATE")
        .bind(room).bind(user).fetch_all(&mut *db).await?;
    use crate::core::events::Fact;
    let mut facts = Vec::new();
    for (previous, local) in active {
        if !local || !ownership::try_exclusive(&mut db, previous).await? {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "A voice call is already active.",
            ));
        }
        close(&mut db, previous, room, user, agent, true).await?;
        facts.push(Fact::VoiceFailed);
    }
    let started_at=sqlx::query_scalar(
        "INSERT INTO public.voice_sessions(id,messenger_room_id,requester_user_id,started_at,created_by)
         VALUES($1,$2,$3,clock_timestamp(),$3) RETURNING extract(epoch FROM started_at)::float8")
        .bind(id).bind(room).bind(user).fetch_one(&mut *db).await?;
    history_notice::notify_update(&mut db, id).await?;
    notify(&mut db, room, id, "active").await?;
    facts.push(Fact::VoiceStarted);
    crate::core::events::commit(db, facts).await?;
    Ok(Session {
        id,
        room,
        user,
        agent,
        connection,
        external,
        call_id: format!("voice-{id}"),
        started_at,
        actor,
        owner,
        state: state.clone(),
        finalized: false,
    })
}

impl Session {
    /// Keep ownership through transport cleanup. A slow or unreachable
    /// authorization store has the same effect as a revoked role.
    pub(crate) async fn revoked(&mut self, pool: &PgPool) {
        let expected = (self.agent, self.connection, self.external.clone());
        let actor = &self.actor;
        let room = self.room;
        let state = &self.state;
        let watch = async {
            loop {
                sleep(Duration::from_secs(2)).await;
                let check = async {
                    let mut db = pool.begin().await?;
                    let target =
                        authorize_room(&mut db, actor, &HeaderMap::new(), room, false, state)
                            .await?;
                    db.commit().await?;
                    Ok::<_, ApiError>(target)
                };
                if !matches!(timeout(Duration::from_secs(5),check).await,Ok(Ok(pair)) if pair==expected)
                {
                    return;
                }
            }
        };
        tokio::select! {
            _=self.owner.revoked()=>{},
            _=watch=>{},
            _=state.shutdown.cancelled()=>{},
        }
    }

    pub(crate) async fn finish(&mut self, pool: &PgPool, failed: bool) -> Result<(), sqlx::Error> {
        if self.finalized {
            return Ok(());
        }
        let mut tx = pool.begin().await?;
        let active=sqlx::query_scalar::<_,bool>(
            "SELECT status='ACTIVE' FROM public.voice_sessions
             WHERE id=$1 AND messenger_room_id=$2 AND requester_user_id=$3 AND deleted_at IS NULL FOR UPDATE")
            .bind(self.id).bind(self.room).bind(self.user).fetch_optional(&mut *tx).await?;
        if active == Some(true) {
            close(&mut tx, self.id, self.room, self.user, self.agent, failed).await?;
        } else if active == Some(false) {
            // An administrative hangup fenced the session before teardown.
            notify(&mut tx, self.room, self.id, "ended").await?;
        }
        use crate::core::events::Fact;
        let fact = if failed { Fact::VoiceFailed } else { Fact::VoiceEnded };
        fact.commit_if(tx, active == Some(true)).await?;
        self.finalized = true;
        Ok(())
    }
}

pub(super) async fn close(
    db: &mut PgConnection,
    id: Uuid,
    room: Uuid,
    user: i32,
    agent: i32,
    failed: bool,
) -> Result<(), sqlx::Error> {
    let session = hangup::Session {
        id,
        agent_id: agent,
    };
    hangup::close_locked(
        db,
        session,
        user,
        None,
        if failed { "ERROR" } else { "COMPLETED" },
        failed.then_some("Browser voice call interrupted."),
    )
    .await
    .map_err(|error| match error {
        StoreError::Database(error) => error,
        _ => sqlx::Error::Protocol("Could not close the voice session.".into()),
    })?;
    notify(db, room, id, "ended").await
}

#[cfg(test)]
pub(crate) mod tests;
