//! Agent speech for a Work with an already authorized Chat recipient.
use super::*;
use serde::Deserialize;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Options {
    voice: String,
    model: String,
    language: String,
    speed: Option<f64>,
    pitch: Option<f64>,
    stability: Option<f64>,
    similarity_boost: Option<f64>,
    style: Option<f64>,
    use_speaker_boost: Option<bool>,
}

pub(crate) async fn selection(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    requester: i32,
) -> Result<serde_json::Value, InferenceError> {
    sqlx::query_scalar("SELECT jsonb_build_array(m.id,m.llm_name,p.id,p.provider_type,p.base_url,p.catalog_code)
        FROM agents a JOIN llms m ON m.id::text=substring(trim(a.voice) FROM '^tts:0*([1-9][0-9]*)$')
        JOIN llm_providers p ON p.id=m.llm_provider_id
        WHERE a.id=$1 AND a.deleted_at IS NULL AND m.deleted_at IS NULL
        AND m.resource_type IN ('voice','model') AND m.service_capabilities ? 'speech'
        AND p.is_active AND p.deleted_at IS NULL AND (p.user_id IS NULL OR p.user_id=$2)
        FOR SHARE OF a,m,p")
        .bind(agent).bind(requester).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)
}

pub(crate) async fn render(
    state: AppState,
    mut tx: Transaction<'static, Postgres>,
    requester: i32,
    agent: i32,
    work: crate::app::llm::store::specialist::avatar::WorkSource,
    text: String,
    options: Options,
) -> Result<Vec<u8>, InferenceError> {
    let count = text.chars().count();
    if count > 10_000
        || text.trim().is_empty()
        || text.contains('\0')
        || ![&options.voice, &options.model, &options.language]
            .iter()
            .all(|v| v.len() <= 256 && !v.chars().any(char::is_control))
        || !(0.25..=4.0).contains(&options.speed.unwrap_or(1.0))
        || !(-20.0..=20.0).contains(&options.pitch.unwrap_or(0.0))
        || [options.stability, options.similarity_boost, options.style]
            .into_iter()
            .flatten()
            .any(|v| !(0.0..=1.0).contains(&v))
    {
        return Err(InferenceError::InvalidRequest(
            "Invalid voice message or speech options.",
        ));
    }
    let model = admit_chat_speech_in(&mut tx, requester, agent, state.encryption.as_deref())
        .await
        .map_err(|e| match e {
            AdmissionError::Inference(e) => e,
            _ => InferenceError::Forbidden,
        })?;
    let (_, audio) = run(
        state,
        &HeaderMap::new(),
        Origin::Work(work),
        tx,
        model,
        json!({"input_characters":count}),
        move |driver| async move {
            driver
                .render(
                    text,
                    crate::bridge::elevenlabs::speech::Options {
                        voice: options.voice.trim(),
                        model: options.model.trim(),
                        language: options.language.trim(),
                        speed: options.speed,
                        stability: options.stability,
                        similarity_boost: options.similarity_boost,
                        style: options.style,
                        use_speaker_boost: options.use_speaker_boost,
                    },
                    options.pitch.unwrap_or(0.0),
                )
                .await
        },
    )
    .await
    .map_err(|_| InferenceError::Unavailable("Voice synthesis failed."))?;
    Ok(audio.bytes)
}
