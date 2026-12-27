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
pub(crate) use native_input::voice_channel as channel;

pub(crate) struct Session {
    pub id: Uuid,
    pub call_id: String,
    pub started_at: f64,
    pub room: Uuid,
    pub user: i32,
    pub agent: i32,
    pub(crate) connection: i32,
    pub(crate) external: String,
    actor: std::sync::Arc<Actor>,
    voice: String,
    profile: Option<i32>,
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
    if !profile::browser_available(db, agent, actor.user.id, state.encryption.as_deref()).await? {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Agent voice calling is not configured.",
        ));
    }
    Ok((agent, connection, external))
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

/// The tool can only ring the requester in its authorized native room.
pub(crate) async fn can_ring(
    db: &mut Transaction<'_, Postgres>, room: Uuid, user: i32, agent: i32, connection: i32,
) -> Result<bool, sqlx::Error> {
    Ok(channel(db, room).await?.is_some_and(|(id,_)| id == connection)
        && direct_room_agent(db, room, user).await? == Some(agent)
        && crate::app::agent::voice_profile(&mut **db, agent).await?.0.is_some())
}

/// Commit the invitation with the tool receipt. The browser only creates
/// a voice session and obtains microphone access after explicit acceptance.
pub(crate) async fn ring(
    db: &mut Transaction<'_, Postgres>, room: Uuid, user: i32, agent: i32, connection: i32,
    operation: Uuid, encryption: Option<&crate::core::params::crypto::Encryption>,
) -> Result<bool, crate::app::harness::contracts::InferenceError> {
    use crate::app::harness::contracts::InferenceError::{Forbidden,Storage};
    if !can_ring(db, room, user, agent, connection).await.map_err(|_|Storage)?
        || !authorize::lock_any(db, user, None, CALL).await.map_err(|_|Storage)?
        || !profile::browser_available(db, agent, user, encryption).await.map_err(|_|Storage)? {
        return Err(Forbidden);
    }
    if sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM voice_sessions
        WHERE messenger_room_id=$1 AND status='ACTIVE' AND deleted_at IS NULL)")
        .bind(room).fetch_one(&mut **db).await.map_err(|_|Storage)? {
        return Ok(false);
    }
    websocket::notify(db, "chat.call", Some(&format!("ChatRoom:{room}")),
        json!({"room_id":room,"call_id":operation,"status":"ringing","user_id":user,
               "expires_at":chrono::Utc::now().timestamp_millis()+45000})).await.map_err(|_|Storage)?;
    Ok(true)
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
    let (voice, profile) = crate::app::agent::voice_profile(&mut *db, agent).await?;
    let voice = voice.ok_or_else(missing)?;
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
        actor: std::sync::Arc::new(actor),
        voice,
        profile,
        owner,
        state: state.clone(),
        finalized: false,
    })
}

pub(crate) struct Pipeline {
    pub state: AppState,
    pub actor: std::sync::Arc<Actor>,
    pub agent: i32,
    pub language: String,
    pub room: Uuid,
    pub session: Uuid,
    voice: String,
    profile: Option<i32>,
}

impl Pipeline {
    pub fn uses_synthesis(&self) -> bool {
        self.voice.trim().starts_with("tts:")
    }

    pub async fn notify_input(&self, db: &mut PgConnection, id: &str, status: &str, message: Option<Uuid>) -> Result<(), sqlx::Error> {
        websocket::notify(db, "chat.voice_transcription", Some(&format!("ChatRoom:{}", self.room)),
            json!({"room_id":self.room,"transcription_id":id,"started_at":chrono::Utc::now(),
                   "status":status,"message_id":message})).await
    }

    pub async fn input_status(&self, id: &str, status: &str) -> Result<(), ApiError> {
        let mut tx = self.authorize().await?;
        self.notify_input(&mut tx, id, status, None).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn greet(&self, text: &str) -> Result<(), ApiError> {
        let mut tx = self.authorize().await?;
        native_input::record_greeting(&mut tx, self.room, self.actor.user.id, self.agent,
            &format!("voice:{}:greeting", self.session), text.trim()).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn authorize(&self) -> Result<Transaction<'static, Postgres>, ApiError> {
        let mut tx = self.state.pool.begin().await?;
        self.authorize_in(&mut tx).await?;
        Ok(tx)
    }

    pub async fn authorize_in(&self, tx: &mut Transaction<'_, Postgres>) -> Result<(), ApiError> {
        let (agent, _, _) = authorize_room(
            tx,
            &self.actor,
            &HeaderMap::new(),
            self.room,
            false,
            &self.state,
        )
        .await?;
        let active = sqlx::query_scalar::<_, bool>(
            "SELECT status='ACTIVE' FROM voice_sessions WHERE id=$1 AND messenger_room_id=$2
             AND requester_user_id=$3 AND deleted_at IS NULL FOR SHARE",
        )
        .bind(self.session)
        .bind(self.room)
        .bind(self.actor.user.id)
        .fetch_optional(&mut **tx)
        .await?;
        crate::app::agent::lock_active_profile(tx, agent)
            .await?
            .ok_or_else(missing)?;
        let (voice, profile) = crate::app::agent::voice_profile(&mut **tx, agent).await?;
        if active != Some(true)
            || agent != self.agent
            || voice.as_ref() != Some(&self.voice)
            || profile != self.profile
        {
            return Err(missing());
        }
        Ok(())
    }
}

impl Session {
    pub(crate) fn pipeline(&self, language: &str) -> Pipeline {
        Pipeline {
            state: self.state.clone(),
            actor: self.actor.clone(),
            agent: self.agent,
            room: self.room,
            session: self.id,
            language: language.to_owned(),
            voice: self.voice.clone(),
            profile: self.profile,
        }
    }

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
                if !matches!(timeout(ownership::DATABASE_TIMEOUT, check).await, Ok(Ok(pair)) if pair == expected)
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
        let fact = if failed {
            Fact::VoiceFailed
        } else {
            Fact::VoiceEnded
        };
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
