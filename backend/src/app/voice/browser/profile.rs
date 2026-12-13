//! Native browser calls use the exact realtime voice selected on the agent.
//! Chat owns admission to the room. No database connection survives the handshake.
use crate::{
    app::{agent::voice_selection, voice::realtime::Settings},
    bridge::openai::realtime::Session,
    core::{
        http::{ApiError, AppState},
        params::{self, crypto::Encryption},
    },
};
use axum::http::StatusCode;
use sqlx::PgConnection;

#[derive(sqlx::FromRow)]
struct Selection {
    id: i32,
    voice: String,
    llm_name: String,
    base_url: String,
    api_key: String,
    name: String,
    job_title: String,
    personality: String,
    job_description: String,
}

struct Profile {
    model: String,
    voice: String,
    base: String,
    credential: String,
    instructions: String,
    greeting: &'static str,
}

fn native_voice(id: i32, selection: &str) -> Option<String> {
    let (model, "realtime_conversation", canonical) = voice_selection(selection.trim())? else {
        return None;
    };
    if model != id {
        return None;
    }
    // The canonical suffix is percent-encoded, including literal plus signs.
    let encoded = canonical.splitn(3, ':').nth(2)?;
    let field = format!("v={encoded}");
    let (_, value) = url::form_urlencoded::parse(field.as_bytes()).next()?;
    Some(value.into_owned())
}

impl Selection {
    fn resolve(self, encryption: &Encryption, language: &str) -> Option<Profile> {
        let voice = native_voice(self.id, &self.voice)?;
        let key = params::reveal_managed_secret(encryption, &self.api_key).ok()?;
        if key.starts_with("gAAAA") && key.as_ref() == self.api_key.as_str() {
            return None;
        }
        let (language, greeting) = match language
            .split(['-', '_'])
            .next()?
            .to_ascii_lowercase()
            .as_str()
        {
            "fr" => ("French", "allo?"),
            "zh" => ("Chinese", "喂？"),
            _ => ("English", "Hello?"),
        };
        let instructions = format!(
            "You are {} in a two-way live audio call. Speak in {language}. \
             Answer the caller's latest turn briefly and naturally. The opening greeting is handled separately. \
             You have no tools, file access or external actions. Never claim to have performed one. \
             Read your profile as editorial HTML when present.\nPosition: {}\nPersonality: {}\nJob description: {}",
            self.name, self.job_title, self.personality, self.job_description
        );
        let profile = Profile {
            model: self.llm_name,
            voice,
            base: self.base_url,
            credential: key.into_owned(),
            instructions,
            greeting,
        };
        Session::available(&profile.base, &profile.credential, profile.settings())
            .then_some(profile)
    }
}

impl Profile {
    fn settings(&self) -> Settings<'_> {
        Settings {
            model: &self.model,
            voice: Some(&self.voice),
            instructions: &self.instructions,
            tools: &[],
            output_audio: true,
        }
    }

    async fn connect(self) -> Result<Session, ApiError> {
        let unavailable = || {
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Realtime voice provider unavailable.",
            )
        };
        let mut session = Session::open(&self.base, &self.credential, self.settings())
            .await
            .map_err(|_| unavailable())?;
        if session.request_response(Some(self.greeting)).await.is_err() {
            let _ = session.close().await;
            return Err(unavailable());
        }
        Ok(session)
    }
}

async fn resolve(
    db: &mut PgConnection,
    agent: i32,
    encryption: Option<&Encryption>,
    language: &str,
) -> Result<Option<Profile>, sqlx::Error> {
    let Some(encryption) = encryption else {
        return Ok(None);
    };
    // Match the identifier as text before parsing the full selection so a
    // malformed or oversized stored identifier cannot trigger an integer cast.
    let row = sqlx::query_as::<_, Selection>(
        "SELECT m.id,a.voice,m.llm_name,p.base_url,p.api_key,
                concat_ws(' ',a.first_name,a.last_name) AS name,
                left(coalesce(a.job_title,''),4096) AS job_title,
                left(coalesce(a.personality,''),4096) AS personality,
                left(coalesce(a.job_description,''),4096) AS job_description
         FROM public.agents a
         JOIN public.llms m ON m.id::text=substring(trim(a.voice) FROM '^realtime:0*([1-9][0-9]*):')
         JOIN public.llm_providers p ON p.id=m.llm_provider_id
         WHERE a.id=$1 AND a.deleted_at IS NULL
           AND m.deleted_at IS NULL AND m.resource_type='model' AND NOT m.is_subscription
           AND m.service_capabilities ? 'realtime_conversation'
           AND p.deleted_at IS NULL AND p.is_active AND p.user_id IS NULL
           AND coalesce(nullif(p.catalog_code,''),p.provider_type)='openai-api'
           AND p.api_key IS NOT NULL",
    )
    .bind(agent)
    .fetch_optional(db)
    .await?;
    Ok(row.and_then(|selection| selection.resolve(encryption, language)))
}

pub(crate) async fn available(
    db: &mut PgConnection,
    agent: i32,
    encryption: Option<&Encryption>,
) -> Result<bool, sqlx::Error> {
    Ok(resolve(db, agent, encryption, "en").await?.is_some())
}

pub(crate) async fn open(
    state: &AppState,
    agent: i32,
    language: &str,
) -> Result<Session, ApiError> {
    let profile = {
        let mut db = state.pool.acquire().await?;
        resolve(&mut db, agent, state.encryption.as_deref(), language).await?
    }
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Realtime voice is not configured.",
        )
    })?;
    profile.connect().await
}

#[cfg(test)]
mod tests;
