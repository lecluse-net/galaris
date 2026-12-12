//! Browser-call discovery while Python owns WebRTC. The live call identifier
//! and start time belong to its process-local call manager, not voice_sessions.
mod relay;

use super::*;
use crate::{
    app::{
        agent::voice_selection,
        chat::speech_status::speech_agents,
        llm::{profile_selection, provider_catalog},
        messenger::native_input::connection_channel_enabled,
    },
    core::params::{self, crypto::Encryption},
};
use axum::{Extension, http::header::CACHE_CONTROL, response::IntoResponse};
use relay::{IceServer, Relay};
use sqlx::PgConnection;
use std::sync::Arc;

pub(super) fn routes() -> Router<AppState> {
    configured(|key, default| std::env::var(key).unwrap_or_else(|_| default.to_owned()))
}

pub(super) fn configured(get_setting: impl Fn(&str, &str) -> String) -> Router<AppState> {
    Router::new()
        .route("/api/chat/rooms/{room_id}/calls/status", get(status))
        .layer(Extension(Arc::new(Relay::configured(get_setting))))
}

#[derive(Serialize)]
struct Status {
    available: bool,
    ice_servers: Vec<IceServer>,
}

async fn status(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(room): Path<Uuid>,
    Extension(relay): Extension<Arc<Relay>>,
) -> Result<impl IntoResponse, ApiError> {
    let (mut db, agent) =
        authorize_direct_room(&state, &actor, &headers, room, CALL, StatusCode::NOT_FOUND).await?;
    let available = relay.available
        && room_ready(&mut db, room).await?
        && voice_ready(&mut db, agent, state.encryption.as_deref()).await?;
    db.commit().await?;
    let ice_servers = relay.servers(actor.user.id, chrono::Utc::now().timestamp());
    Ok((
        [(CACHE_CONTROL, "private, no-store")],
        Json(Status {
            available,
            ice_servers,
        }),
    ))
}

async fn room_ready(db: &mut Transaction<'_, Postgres>, room: Uuid) -> Result<bool, sqlx::Error> {
    let connection = sqlx::query_as::<_, (i32, i32)>(
        "SELECT c.service_id,c.id FROM public.messenger_rooms r
         JOIN public.connections c ON c.id=r.connection_id AND c.active
         WHERE r.id=$1 AND c.agent_id=(
             SELECT min(u.agent_id) FROM public.messenger_room_users m
             JOIN public.messenger_users u ON u.id=m.user_id AND u.is_ai AND u.deleted_at IS NULL
             WHERE m.room_id=r.id HAVING count(*)=1
         )",
    )
    .bind(room)
    .fetch_optional(&mut **db)
    .await?;
    match connection {
        Some((service, id)) => connection_channel_enabled(db, service, id).await,
        None => Ok(false),
    }
}

async fn voice_ready(
    db: &mut PgConnection,
    agent: i32,
    encryption: Option<&Encryption>,
) -> Result<bool, sqlx::Error> {
    let (voice, profile): (Option<String>, Option<i32>) =
        sqlx::query_as("SELECT voice,profile_id FROM public.agents WHERE id=$1")
            .bind(agent)
            .fetch_one(&mut *db)
            .await?;
    let Some((model, mode, _)) = voice.as_deref().and_then(|v| voice_selection(v.trim())) else {
        return Ok(false);
    };
    if mode == "realtime_conversation" {
        // Only the OpenAI API bridge registers full duplex native audio.
        return sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.llms m JOIN public.llm_providers p
                ON p.id=m.llm_provider_id AND p.is_active AND p.deleted_at IS NULL
             WHERE m.id=$1 AND m.deleted_at IS NULL AND m.service_capabilities ? 'realtime_conversation'
               AND coalesce(nullif(p.catalog_code,''),p.provider_type)='openai-api')",
        )
        .bind(model)
        .fetch_one(db)
        .await;
    }
    if speech_agents(db, &[agent], &[agent]).await?.is_empty() {
        return Ok(false);
    }
    let profile = match profile {
        Some(id) => Some(id),
        None => profile_selection::current_profile_id(db).await?,
    };
    let provider = sqlx::query_as::<_, Transcription>(
        "SELECT p.catalog_code,p.provider_type,p.base_url,p.api_key
         FROM public.llm_profiles profile
         JOIN public.llms m ON m.id=profile.transcription_llm_id AND m.deleted_at IS NULL
         JOIN public.llm_providers p ON p.id=m.llm_provider_id AND p.is_active AND p.deleted_at IS NULL
         WHERE profile.id=$1",
    )
    .bind(profile)
    .fetch_optional(db)
    .await?;
    Ok(provider.is_some_and(|p| p.available(encryption)))
}

#[derive(sqlx::FromRow)]
struct Transcription {
    catalog_code: Option<String>,
    provider_type: String,
    base_url: String,
    api_key: Option<String>,
}

impl Transcription {
    fn available(&self, encryption: Option<&Encryption>) -> bool {
        let endpoint = self.base_url.trim().trim_end_matches('/');
        if endpoint.is_empty() {
            return false;
        }
        let code = self.catalog_code.as_deref().filter(|v| !v.is_empty());
        let profile = code
            .and_then(provider_catalog::by_code)
            .or_else(|| provider_catalog::by_endpoint(endpoint));
        if let Some(profile) = profile {
            if !profile.capabilities.contains(&"transcription") {
                return false;
            }
            if profile.auth_type == "api_key"
                && !self.api_key.as_deref().is_some_and(|key| {
                    encryption.is_some_and(|cipher| {
                        params::reveal_managed_secret(cipher, key)
                            .is_ok_and(|plain| !plain.trim().is_empty())
                    })
                })
            {
                return false;
            }
        }
        self.provider_type == "openai_compatible"
            || matches!(
                code.unwrap_or(&self.provider_type),
                "elevenlabs" | "huggingface" | "openrouter"
            )
    }
}
