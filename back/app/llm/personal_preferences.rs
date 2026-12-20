use std::collections::BTreeMap;

use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, PgConnection, PgExecutor};

use super::{discovery, provider_admin, provider_resources};
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::{Actor, lock_account_sharing, profile},
};

const UPDATE: &str = "UPDATE_USER";

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Tts,
    Realtime,
}

impl Mode {
    fn code(self) -> &'static str {
        match self {
            Self::Tts => "tts",
            Self::Realtime => "realtime",
        }
    }
    fn capability(self) -> &'static str {
        match self {
            Self::Tts => "speech",
            Self::Realtime => "realtime_conversation",
        }
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Preferences {
    profile_id: Option<i32>,
    voice_llm_id: Option<i32>,
    #[serde(default)]
    voice_mode: Mode,
    voice_code: Option<String>,
}

impl Preferences {
    fn validated(mut self, status: StatusCode) -> Result<Self, ApiError> {
        let invalid = |message| ApiError::new(status, message);
        if self.profile_id.is_some_and(|id| id < 1) || self.voice_llm_id.is_some_and(|id| id < 1) {
            return Err(invalid("Model and profile identifiers must be positive"));
        }
        if self
            .voice_code
            .as_ref()
            .is_some_and(|code| code.contains('\0') || code.chars().count() > 300)
        {
            return Err(invalid("Voice code must contain at most 300 characters"));
        }
        match self.voice_mode {
            Mode::Tts if self.voice_code.is_some() => {
                return Err(invalid("TTS selections do not have a native voice code"));
            }
            Mode::Realtime => {
                self.voice_code = self.voice_code.map(|code| code.trim().to_owned());
                if self.voice_llm_id.is_none()
                    || self.voice_code.as_deref().is_none_or(str::is_empty)
                {
                    return Err(invalid(
                        "A realtime voice requires a model and a voice code",
                    ));
                }
            }
            _ => {}
        }
        Ok(self)
    }
}

async fn load(db: impl PgExecutor<'_>, id: i32) -> Result<Preferences, ApiError> {
    let row: Option<(Option<i32>,Option<i32>,String,Option<String>)>=sqlx::query_as("SELECT profile_id,voice_llm_id,voice_mode,voice_code FROM user_llm_preferences WHERE user_id=$1")
        .bind(id).fetch_optional(db).await?;
    let Some((profile_id, voice_llm_id, mode, voice_code)) = row else {
        return Ok(Preferences::default());
    };
    let voice_mode = match mode.as_str() {
        "tts" => Mode::Tts,
        "realtime" => Mode::Realtime,
        _ => return Err(ApiError::internal()),
    };
    Preferences {
        profile_id,
        voice_llm_id,
        voice_mode,
        voice_code,
    }
    .validated(StatusCode::INTERNAL_SERVER_ERROR)
}

async fn write(
    db: &mut PgConnection,
    id: i32,
    values: &Preferences,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    if let Some(profile) = values.profile_id {
        let found =
            sqlx::query_scalar::<_, i32>("SELECT id FROM llm_profiles WHERE id=$1 FOR KEY SHARE")
                .bind(profile)
                .fetch_optional(&mut *db)
                .await?;
        if found.is_none() {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                localized(
                    headers,
                    [
                        "This model profile is no longer available",
                        "Ce profil de modèles n’est plus disponible",
                        "此模型配置已不可用",
                    ],
                ),
            ));
        }
    }
    if let Some(voice) = values.voice_llm_id {
        let found=sqlx::query_scalar::<_,i32>("SELECT m.id FROM llms m JOIN llm_providers p ON p.id=m.llm_provider_id
            WHERE m.id=$1 AND m.deleted_at IS NULL AND p.deleted_at IS NULL AND p.is_active AND m.service_capabilities ? $2 FOR SHARE OF m,p")
            .bind(voice).bind(values.voice_mode.capability()).fetch_optional(&mut *db).await?;
        if found.is_none() {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                localized(
                    headers,
                    [
                        "The selected voice model is not available",
                        "Le modèle vocal sélectionné n’est pas disponible",
                        "所选语音模型不可用",
                    ],
                ),
            ));
        }
    }
    sqlx::query("INSERT INTO user_llm_preferences(user_id,profile_id,voice_llm_id,voice_mode,voice_code) VALUES($1,$2,$3,$4,$5)
        ON CONFLICT (user_id) DO UPDATE SET profile_id=excluded.profile_id,voice_llm_id=excluded.voice_llm_id,
        voice_mode=excluded.voice_mode,voice_code=excluded.voice_code
        WHERE (user_llm_preferences.profile_id,user_llm_preferences.voice_llm_id,
               user_llm_preferences.voice_mode,user_llm_preferences.voice_code)
          IS DISTINCT FROM (excluded.profile_id,excluded.voice_llm_id,excluded.voice_mode,excluded.voice_code)")
        .bind(id).bind(values.profile_id).bind(values.voice_llm_id).bind(values.voice_mode.code()).bind(&values.voice_code).execute(db).await?;
    Ok(())
}

pub(crate) fn write_account_settings<'a>(
    db: &'a mut PgConnection,
    id: i32,
    payload: Value,
    headers: &'a HeaderMap,
) -> BoxFuture<'a, Result<(), ApiError>> {
    Box::pin(async move {
        let value: Preferences = serde_json::from_value(payload)
            .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "Invalid model preferences"))?;
        let value = value.validated(StatusCode::BAD_REQUEST)?;
        write(db, id, &value, headers).await
    })
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/llm/me/preferences",
            get(own_preferences).put(save_own),
        )
        .route("/api/llm/me/options", get(options))
        .route("/api/llm/me/native-voices", get(native_voices))
        .route(
            "/api/llm/users/{id}/preferences",
            get(user_preferences).put(save_user),
        )
}

async fn own_preferences(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Preferences>, ApiError> {
    actor.require_web_session(&headers)?;
    Ok(Json(load(&state.pool, actor.user.id).await?))
}

async fn user_preferences(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Preferences>, ApiError> {
    actor.require_web_session(&headers)?;
    authorize::require_any(&state.pool, &actor, &headers, &["READ_USER", UPDATE]).await?;
    profile(&state.pool, id).await?;
    Ok(Json(load(&state.pool, id).await?))
}

async fn save_own(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<Preferences>, JsonRejection>,
) -> Result<Json<Preferences>, ApiError> {
    let id = actor.user.id;
    save(state, actor, headers, id, body, false).await
}

async fn save_user(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    body: Result<Json<Preferences>, JsonRejection>,
) -> Result<Json<Preferences>, ApiError> {
    save(state, actor, headers, id, body, true).await
}

async fn save(
    state: AppState,
    actor: Actor,
    headers: HeaderMap,
    id: i32,
    body: Result<Json<Preferences>, JsonRejection>,
    admin: bool,
) -> Result<Json<Preferences>, ApiError> {
    actor.require_web_session(&headers)?;
    if admin {
        authorize::require_any(&state.pool, &actor, &headers, &[UPDATE]).await?;
    }
    let Json(value) = body.map_err(|_| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid model preferences",
        )
    })?;
    let value = value.validated(StatusCode::UNPROCESSABLE_ENTITY)?;
    let mut tx = state.pool.begin().await?;
    if admin {
        lock_account_sharing(&mut tx).await?;
    }
    actor.lock_web_session(&mut tx, &headers).await?;
    if admin {
        if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &[UPDATE]).await? {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Missing privilege: ['UPDATE_USER']",
            ));
        }
        crate::core::user::lock_reference(&mut tx, id)
            .await?
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "User not found"))?;
    }
    write(&mut tx, id, &value, &headers).await?;
    tx.commit().await?;
    Ok(Json(value))
}

#[derive(Deserialize)]
struct OptionsQuery {
    include_native_voices: Option<String>,
}

#[derive(Serialize, FromRow)]
struct Choice {
    id: i32,
    label: String,
}

#[derive(FromRow, PartialEq)]
struct Voice {
    id: i32,
    label: String,
    provider_id: i32,
    provider_name: String,
    provider_version: String,
    speech: bool,
    realtime: bool,
}

#[derive(Serialize)]
struct NativeVoice {
    model_id: i32,
    voice_code: String,
    label: String,
    caption: String,
}

#[derive(Serialize)]
struct Options {
    profiles: Vec<Choice>,
    current_profile_id: Option<i32>,
    voices: Vec<Choice>,
    #[serde(flatten)]
    native: NativeOptions,
}

async fn options(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<OptionsQuery>,
) -> Result<Json<Options>, ApiError> {
    actor.require_web_session(&headers)?;
    let include_native =
        crate::core::http::query_flag(query.include_native_voices.as_deref())?.unwrap_or(true);
    let (voices, native) = if include_native {
        let resources = voice_resources(&state.pool, true, true).await?;
        let voices = resources.iter().filter(|v| v.speech).map(|v| Choice {
            id: v.id,
            label: format!("{} — {}", v.provider_name, v.label),
        }).collect();
        (voices, discover_native(&state, &resources).await)
    } else {
        let models = discovery::models(&state.pool).await?;
        let voices = models.iter().filter(|m| m.speech && m.active).filter_map(|m| Some(Choice {
            id: m.id,
            label: format!("{} — {}", m.provider.as_ref()?, m.label),
        })).collect();
        (voices, NativeOptions::default())
    };
    let result = Options {
        profiles: discovery::profiles(&state.pool).await?.iter()
            .map(|p| Choice { id: p.id, label: p.label.clone() })
            .collect(),
        current_profile_id: discovery::current(&state.pool).await?,
        voices,
        native,
    };
    Ok(Json(result))
}

#[derive(Default, Serialize)]
struct NativeOptions {
    native_voices: Vec<NativeVoice>,
    native_voices_error: bool,
}

async fn native_voices(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<NativeOptions>, ApiError> {
    actor.require_web_session(&headers)?;
    let resources = voice_resources(&state.pool, false, true).await?;
    Ok(Json(discover_native(&state, &resources).await))
}

async fn voice_resources(
    db: impl PgExecutor<'_>,
    speech: bool,
    realtime: bool,
) -> Result<Vec<Voice>, ApiError> {
    let resources:Vec<Voice>=sqlx::query_as("SELECT m.id,m.label,p.id AS provider_id,p.name AS provider_name,
        encode(sha256(convert_to(to_jsonb(p)::text,'UTF8')),'hex') AS provider_version,
        m.service_capabilities ? 'speech' AS speech, m.service_capabilities ? 'realtime_conversation' AS realtime
        FROM llms m JOIN llm_providers p ON p.id=m.llm_provider_id
        WHERE m.deleted_at IS NULL AND p.deleted_at IS NULL AND p.is_active AND (($2 AND m.service_capabilities ? 'speech')
          OR ($1 AND m.service_capabilities ? 'realtime_conversation')) ORDER BY m.label,m.id")
        .bind(realtime).bind(speech).fetch_all(db).await?;
    Ok(resources)
}

async fn discover_native(state: &AppState, resources: &[Voice]) -> NativeOptions {
    let mut result = NativeOptions::default();
    let mut providers = BTreeMap::<i32, Vec<&Voice>>::new();
    for voice in resources.iter().filter(|resource| resource.realtime) {
        providers.entry(voice.provider_id).or_default().push(voice);
    }
    if providers.is_empty() {
        return result;
    }
    let ids = providers.keys().copied().collect::<Vec<_>>();
    let Ok(mut connections) = provider_admin::active_for_discovery(&state.pool, &ids).await else {
        result.native_voices_error = true;
        return result;
    };
    // Group discovery calls while preserving the database's label ordering.
    for provider in resources
        .iter()
        .filter(|voice| voice.realtime)
        .map(|voice| voice.provider_id)
    {
        let Some(models) = providers.remove(&provider) else {
            continue;
        };
        let Some(provider) = connections.remove(&provider) else {
            result.native_voices_error = true;
            continue;
        };
        let Ok(voices) = provider_resources::discover_live(state, &provider, "speech").await else {
            result.native_voices_error = true;
            continue;
        };
        for model in models {
            for voice in voices
                .iter()
                .filter(|voice| voice["resource_type"] == "voice")
            {
                let Some(id) = voice["id"].as_str() else {
                    continue;
                };
                let name = voice["name"]
                    .as_str()
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| id.strip_prefix("voice:").unwrap_or(id));
                result.native_voices.push(NativeVoice {
                    model_id: model.id,
                    voice_code: id.to_owned(),
                    label: name.to_owned(),
                    caption: format!("{} · {}", provider.name, model.label),
                });
            }
        }
    }
    result
}

/// Revalidate the exact provider configuration and model selection after
/// discovery. No provider credential or endpoint leaves this module.
#[derive(PartialEq)]
pub(crate) struct LiveVoices(Vec<Voice>);
impl LiveVoices {
    pub(crate) async fn current(db: &mut PgConnection) -> Result<Self, ApiError> {
        Ok(Self(voice_resources(db, false, true).await?))
    }
    pub(crate) async fn discover(&self, state: &AppState) -> Vec<(i32, String, String)> {
        discover_native(state, &self.0)
            .await
            .native_voices
            .into_iter()
            .map(|v| (v.model_id, v.voice_code, v.label))
            .collect()
    }
}
