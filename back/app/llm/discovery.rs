//! Public configuration for discovery. A model in these lists is not proof
//! of access or availability. Admission, pricing and live voice discovery
//! continue to read the selected configuration in their own transaction.

use super::profile_selection::{CURRENT_PROFILE_PARAM, current_profile_id};
use crate::core::{params, store::Store};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, PgExecutor, PgPool};
use std::{mem::size_of, sync::Arc};

#[derive(Serialize, FromRow)]
pub(super) struct Profile {
    pub id: i32,
    pub label: String,
    code: String,
    #[serde(skip)]
    pub is_default_fallback: bool,
    decision_fallback_policy: String,
    decision_llm_id: Option<i32>,
    text_ultra_low_llm_id: Option<i32>,
    text_low_llm_id: Option<i32>,
    text_standard_llm_id: Option<i32>,
    text_high_llm_id: Option<i32>,
    text_ultra_low_reasoning_effort: Option<String>,
    text_low_reasoning_effort: Option<String>,
    text_standard_reasoning_effort: Option<String>,
    text_high_reasoning_effort: Option<String>,
    vision_llm_id: Option<i32>,
    document_llm_id: Option<i32>,
    audio_llm_id: Option<i32>,
    video_llm_id: Option<i32>,
    image_llm_id: Option<i32>,
    sound_generation_llm_id: Option<i32>,
    music_generation_llm_id: Option<i32>,
    video_generation_llm_id: Option<i32>,
    transcription_llm_id: Option<i32>,
    vector_llm_id: Option<i32>,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    created_at: DateTime<Utc>,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    updated_at: DateTime<Utc>,
}

static PROFILES: Store<(), Vec<Profile>> =
    Store::new(&["llm_profiles"], 1, 256 * 1024, |_, rows| {
        if rows.is_empty() || rows.len() > 256 {
            return usize::MAX;
        }
        let bytes = size_of::<Vec<Profile>>()
            .saturating_add(rows.capacity().saturating_mul(size_of::<Profile>()));
        rows.iter().fold(bytes, |bytes, row| {
            [
                Some(&row.label),
                Some(&row.code),
                Some(&row.decision_fallback_policy),
                row.text_ultra_low_reasoning_effort.as_ref(),
                row.text_low_reasoning_effort.as_ref(),
                row.text_standard_reasoning_effort.as_ref(),
                row.text_high_reasoning_effort.as_ref(),
            ]
            .into_iter()
            .flatten()
            .fold(bytes, |n, s| n.saturating_add(s.capacity()))
        })
    });

pub(super) async fn profiles(pool: &PgPool) -> Result<Arc<Vec<Profile>>, sqlx::Error> {
    PROFILES
        .get_or_try_init(pool, (), || {
            sqlx::query_as("SELECT * FROM public.llm_profiles ORDER BY id").fetch_all(pool)
        })
        .await
}

#[derive(FromRow)]
pub(super) struct Model {
    pub id: i32,
    pub code: String,
    pub label: String,
    pub context_length: Option<i32>,
    pub provider: Option<String>,
    pub chat: bool,
    pub speech: bool,
    pub active: bool,
    name: String,
    decision: bool,
}

static MODELS: Store<(), Vec<Model>> =
    Store::new(&["llms", "llm_providers"], 1, 512 * 1024, |_, rows| {
        if rows.is_empty() || rows.len() > 2048 {
            return usize::MAX;
        }
        let bytes = size_of::<Vec<Model>>()
            .saturating_add(rows.capacity().saturating_mul(size_of::<Model>()));
        rows.iter().fold(bytes, |bytes, row| {
            bytes
                .saturating_add(row.code.capacity())
                .saturating_add(row.label.capacity())
                .saturating_add(row.name.capacity())
                .saturating_add(row.provider.as_ref().map_or(0, String::capacity))
        })
    });

pub(super) async fn models(pool: &PgPool) -> Result<Arc<Vec<Model>>, sqlx::Error> {
    MODELS.get_or_try_init(pool, (), || models_in(pool)).await
}

// Lab accepts historical models with a deleted provider. The proxy
// requires an existing provider, voice options also require activation.
const MODEL_FIELDS: &str = "m.id,m.label,m.code,m.llm_name AS name,m.context_length,
     m.service_capabilities ? 'chat' AS chat,
     m.service_capabilities ? 'decision' AS decision,
     m.service_capabilities ? 'speech' AS speech,
     p.name AS provider,coalesce(p.is_active,false) AS active";
const MODEL_SOURCE: &str = "public.llms m LEFT JOIN public.llm_providers p
       ON p.id=m.llm_provider_id AND p.deleted_at IS NULL";

pub(super) async fn models_in(db: impl PgExecutor<'_>) -> Result<Vec<Model>, sqlx::Error> {
    sqlx::query_as(&format!(
        "SELECT {MODEL_FIELDS} FROM {MODEL_SOURCE}
         WHERE m.deleted_at IS NULL ORDER BY m.label,m.id",
    ))
    .fetch_all(db)
    .await
}

pub(super) async fn current(pool: &PgPool) -> Result<Option<i32>, sqlx::Error> {
    Ok(params::stored_value(pool, CURRENT_PROFILE_PARAM)
        .await?
        .and_then(|value| value.trim().parse().ok()))
}

/// Agent tools run inside their own grant snapshot and ask for one page.
/// Return the exact total even for a page beyond the last stored model.
pub(crate) async fn profile_options(
    db: &mut PgConnection,
    skip: i64,
    limit: i64,
) -> Result<(Value, i64), sqlx::Error> {
    sqlx::query_as(
        "WITH page AS (SELECT id,label FROM public.llm_profiles ORDER BY id OFFSET $1 LIMIT $2)
         SELECT coalesce(jsonb_agg(jsonb_build_object('id',id,'label',label,'agent_id',null)
                          ORDER BY id),'[]'::jsonb),
                (SELECT count(*) FROM public.llm_profiles)
         FROM page",
    )
    .bind(skip)
    .bind(limit)
    .fetch_one(db)
    .await
}

pub(crate) async fn speech_options(
    db: &mut PgConnection,
    skip: i64,
    limit: i64,
) -> Result<(Value, i64), sqlx::Error> {
    sqlx::query_as(
        "WITH choices AS (
            SELECT m.id,m.label FROM public.llms m JOIN public.llm_providers p ON p.id=m.llm_provider_id
            WHERE m.deleted_at IS NULL AND p.deleted_at IS NULL AND p.is_active
              AND m.service_capabilities ? 'speech'
         ), page AS (SELECT * FROM choices ORDER BY label,id OFFSET $1 LIMIT $2)
         SELECT coalesce(jsonb_agg(jsonb_build_object('value','tts:'||id::text,'label',label,'agent_id',null)
                          ORDER BY label,id),'[]'::jsonb),
                (SELECT count(*) FROM choices)
         FROM page",
    )
    .bind(skip)
    .bind(limit)
    .fetch_one(db)
    .await
}

#[derive(Clone, Copy, Default, FromRow)]
struct Defaults {
    text_high_llm_id: Option<i32>,
    decision_llm_id: Option<i32>,
    text_low_llm_id: Option<i32>,
}

pub(crate) async fn evaluation_models(pool: &PgPool) -> Result<Value, sqlx::Error> {
    let selected = current(pool).await?;
    let profiles = profiles(pool).await?;
    let defaults = profiles
        .iter()
        .find(|p| Some(p.id) == selected)
        .map(|p| Defaults {
            text_high_llm_id: p.text_high_llm_id,
            decision_llm_id: p.decision_llm_id,
            text_low_llm_id: p.text_low_llm_id,
        })
        .unwrap_or_default();
    let models = models(pool).await?;
    Ok(evaluation(&models, defaults))
}

pub(crate) async fn evaluation_models_in(db: &mut PgConnection) -> Result<Value, sqlx::Error> {
    #[derive(FromRow)]
    struct Choice {
        #[sqlx(flatten)]
        model: Model,
        #[sqlx(flatten)]
        defaults: Defaults,
    }
    let selected = current_profile_id(db).await?;
    let choices = sqlx::query_as::<_, Choice>(&format!(
        "SELECT {MODEL_FIELDS},f.text_high_llm_id,f.decision_llm_id,f.text_low_llm_id
         FROM {MODEL_SOURCE} LEFT JOIN public.llm_profiles f ON f.id=$1
         WHERE m.deleted_at IS NULL ORDER BY m.label,m.id",
    ))
    .bind(selected)
    .fetch_all(db)
    .await?;
    let defaults = choices
        .first()
        .map(|choice| choice.defaults)
        .unwrap_or_default();
    let models = choices
        .into_iter()
        .map(|choice| choice.model)
        .collect::<Vec<_>>();
    Ok(evaluation(&models, defaults))
}

fn evaluation(models: &[Model], defaults: Defaults) -> Value {
    let present = |id: Option<i32>| id.filter(|id| models.iter().any(|m| m.id == *id));
    let high = present(defaults.text_high_llm_id);
    let dispatcher =
        present(defaults.decision_llm_id).or_else(|| present(defaults.text_low_llm_id));
    let choice = |m: &Model| json!({"id":m.id, "label":m.label, "code":m.code, "model":m.name});
    json!({
        "lab_llm_id":high, "dispatcher_llm_id":dispatcher,
        "llms":models.iter().filter(|m| m.chat).map(choice).collect::<Vec<_>>(),
        "decision_llms":models.iter().filter(|m| m.decision).map(choice).collect::<Vec<_>>()
    })
}
