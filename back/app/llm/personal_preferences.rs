//! Personal model and speech selections, independent of provider operations.

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use serde::Serialize;
use serde_json::Value;

use crate::dbadmin::{CURRENT_PARAM, parse_profile_id};

#[path = "personal_preference_validation.rs"]
mod validation;
pub use validation::{ValidationIssue, parse_integer, parse_selection};

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceMode {
    #[default]
    Tts,
    Realtime,
}

impl VoiceMode {
    fn stored(self) -> &'static str {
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

#[derive(Default, Serialize)]
pub struct Preferences {
    pub profile_id: Option<i64>,
    pub voice_llm_id: Option<i64>,
    pub voice_mode: VoiceMode,
    pub voice_code: Option<String>,
}

fn trim_voice_code(value: &str) -> &str {
    value.trim_matches(|ch: char| ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch))
}

impl Preferences {
    pub fn normalize_voice(&mut self) -> Result<(), &'static str> {
        match self.voice_mode {
            VoiceMode::Tts if self.voice_code.is_some() => {
                Err("TTS selections do not have a native voice code")
            }
            VoiceMode::Tts => Ok(()),
            VoiceMode::Realtime => {
                let code = self
                    .voice_code
                    .as_deref()
                    .map(trim_voice_code)
                    .filter(|code| !code.is_empty());
                if self.voice_llm_id.is_none() || code.is_none() {
                    return Err("a realtime voice requires a model and a voice code");
                }
                self.voice_code = code.map(str::to_owned);
                Ok(())
            }
        }
    }
}

pub async fn read(db: &mut PgConnection, user: i32) -> Result<Preferences, Error> {
    let row = query(
        "SELECT profile_id,voice_llm_id,voice_mode,voice_code
         FROM public.user_llm_preferences WHERE user_id=$1",
    )
    .bind(user)
    .fetch_optional(db)
    .await?;
    let Some(row) = row else {
        return Ok(Preferences::default());
    };
    let mode = match row.try_get::<&str, _>("voice_mode")? {
        "tts" => VoiceMode::Tts,
        "realtime" => VoiceMode::Realtime,
        _ => return Err(Error::Protocol("invalid stored personal voice mode".into())),
    };
    let mut result = Preferences {
        profile_id: row.try_get::<Option<i32>, _>("profile_id")?.map(i64::from),
        voice_llm_id: row
            .try_get::<Option<i32>, _>("voice_llm_id")?
            .map(i64::from),
        voice_mode: mode,
        voice_code: row.try_get("voice_code")?,
    };
    result
        .normalize_voice()
        .map_err(|error| Error::Protocol(error.to_owned()))?;
    Ok(result)
}

pub enum Rejection {
    ProfileUnavailable,
    VoiceUnavailable,
    Database(Error),
}

impl From<Error> for Rejection {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

/// Persist a full replacement for the verified user. The caller keeps its
/// authenticated account and this write in the same transaction.
pub async fn write(
    db: &mut PgConnection,
    user: i32,
    preferences: &Preferences,
) -> Result<(), Rejection> {
    let profile = preferences
        .profile_id
        .map(i32::try_from)
        .transpose()
        .map_err(|_| Rejection::ProfileUnavailable)?;
    if let Some(id) = profile {
        let visible: Option<i32> =
            query_scalar("SELECT id FROM public.llm_profiles WHERE id=$1 FOR KEY SHARE")
                .bind(id)
                .fetch_optional(&mut *db)
                .await?;
        if visible.is_none() {
            return Err(Rejection::ProfileUnavailable);
        }
    }
    let voice = preferences
        .voice_llm_id
        .map(i32::try_from)
        .transpose()
        .map_err(|_| Rejection::VoiceUnavailable)?;
    if let Some(id) = voice {
        let available: Option<i32> = query_scalar(
            "SELECT l.id FROM public.llms l JOIN public.llm_providers p ON p.id=l.llm_provider_id
             WHERE l.id=$1 AND l.deleted_at IS NULL AND p.deleted_at IS NULL AND p.is_active
               AND l.service_capabilities @> jsonb_build_array($2::text) FOR SHARE OF l,p",
        )
        .bind(id)
        .bind(preferences.voice_mode.capability())
        .fetch_optional(&mut *db)
        .await?;
        if available.is_none() {
            return Err(Rejection::VoiceUnavailable);
        }
    }
    query(
        "INSERT INTO public.user_llm_preferences (user_id,profile_id,voice_llm_id,voice_mode,voice_code)
         VALUES ($1,$2,$3,$4,$5)
         ON CONFLICT (user_id) DO UPDATE SET profile_id=EXCLUDED.profile_id,
             voice_llm_id=EXCLUDED.voice_llm_id, voice_mode=EXCLUDED.voice_mode, voice_code=EXCLUDED.voice_code",
    ).bind(user).bind(profile).bind(voice).bind(preferences.voice_mode.stored())
        .bind(preferences.voice_code.as_deref()).execute(db).await?;
    Ok(())
}

#[derive(Serialize)]
pub struct Options {
    profiles: Value,
    current_profile_id: Option<i32>,
    voices: Value,
    native_voices: [Value; 0],
    native_voices_error: bool,
}

pub enum OptionRead {
    Local(Options),
    RequiresNativeDiscovery,
}

/// Profile and TTS choices use only local, live resources. Legacy callers
/// requesting remote discovery get a distinct outcome if discovery is needed.
pub async fn options(db: &mut PgConnection, include_native: bool) -> Result<OptionRead, Error> {
    if include_native {
        let realtime: bool = query_scalar(
            "SELECT EXISTS(SELECT 1 FROM public.llms l JOIN public.llm_providers p ON p.id=l.llm_provider_id
             WHERE l.deleted_at IS NULL AND p.deleted_at IS NULL AND p.is_active
               AND l.service_capabilities @> '[\"realtime_conversation\"]'::jsonb)",
        ).fetch_one(&mut *db).await?;
        if realtime {
            return Ok(OptionRead::RequiresNativeDiscovery);
        }
    }
    let active: Option<String> = query_scalar("SELECT value FROM public.params WHERE name=$1")
        .bind(CURRENT_PARAM)
        .fetch_optional(&mut *db)
        .await?
        .flatten();
    let profiles = query_scalar(
        "SELECT coalesce(jsonb_agg(jsonb_build_object('id',id,'label',label) ORDER BY id), '[]'::jsonb)
         FROM public.llm_profiles",
    ).fetch_one(&mut *db).await?;
    let voices = query_scalar(
        "SELECT coalesce(jsonb_agg(jsonb_build_object('id',l.id,'label',p.name || ' — ' || l.label)
                ORDER BY l.label,l.id), '[]'::jsonb)
         FROM public.llms l JOIN public.llm_providers p ON p.id=l.llm_provider_id
         WHERE l.deleted_at IS NULL AND p.deleted_at IS NULL AND p.is_active
           AND l.service_capabilities @> '[\"speech\"]'::jsonb",
    )
    .fetch_one(db)
    .await?;
    Ok(OptionRead::Local(Options {
        profiles,
        current_profile_id: active.as_deref().and_then(parse_profile_id),
        voices,
        native_voices: [],
        native_voices_error: false,
    }))
}
