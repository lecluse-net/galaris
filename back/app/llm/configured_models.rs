use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

use super::{
    profile_selection,
    provider_admin::{self, provided},
    provider_resources, provider_signed,
};
use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};

pub(super) const EDIT: &[&str] = &["LLM_MODEL_EDIT"];

const MODALITIES: &[&str] = &[
    "input_text",
    "input_image",
    "input_file",
    "input_video",
    "input_audio",
    "output_text",
    "output_image",
    "output_file",
    "output_video",
    "output_audio",
];
const RATES: &[(&str, &str)] = &[
    ("input", "cost_per_input_token"),
    ("cached_input", "cost_per_cached_input_token"),
    ("output", "cost_per_output_token"),
];
const MODELS: &[&str] = &[
    "llm_provider_id",
    "code",
    "llm_name",
    "label",
    "resource_type",
    "primary_capability",
    "service_capabilities",
    "pricing",
    "context_length",
    "cost_per_input_token",
    "cost_per_cached_input_token",
    "cost_per_output_token",
    "pricing_auto_update",
    "is_subscription",
    "input_text",
    "input_image",
    "input_file",
    "input_video",
    "input_audio",
    "output_text",
    "output_image",
    "output_file",
    "output_video",
    "output_audio",
    "pricing_updated_at",
    "pricing_last_attempt_at",
    "pricing_refresh_error",
    "pricing_provenance",
];

#[derive(Default, Deserialize)]
pub(super) struct ModelPatch {
    pub llm_provider_id: Option<i32>,
    code: Option<String>,
    llm_name: Option<String>,
    label: Option<String>,
    resource_type: Option<String>,
    primary_capability: Option<String>,
    service_capabilities: Option<Vec<String>>,
    pricing: Option<Map<String, Value>>,
    #[serde(default, deserialize_with = "provided")]
    context_length: Option<Option<i32>>,
    #[serde(default, deserialize_with = "provided")]
    cost_per_input_token: Option<Option<f64>>,
    #[serde(default, deserialize_with = "provided")]
    cost_per_cached_input_token: Option<Option<f64>>,
    #[serde(default, deserialize_with = "provided")]
    cost_per_output_token: Option<Option<f64>>,
    pricing_auto_update: Option<bool>,
    is_subscription: Option<bool>,
    input_text: Option<bool>,
    input_image: Option<bool>,
    input_file: Option<bool>,
    input_video: Option<bool>,
    input_audio: Option<bool>,
    output_text: Option<bool>,
    output_image: Option<bool>,
    output_file: Option<bool>,
    output_video: Option<bool>,
    output_audio: Option<bool>,
}

impl ModelPatch {
    fn apply(self, model: &mut Map<String, Value>, creating: bool) -> Result<(), ApiError> {
        let identity_changed = [
            ("llm_provider_id", self.llm_provider_id.map(|id| json!(id))),
            ("llm_name", self.llm_name.as_ref().map(|name| json!(name))),
            (
                "primary_capability",
                self.primary_capability.as_ref().map(|name| json!(name)),
            ),
        ]
        .into_iter()
        .any(|(key, value)| value.is_some_and(|value| model.get(key) != Some(&value)));
        if identity_changed {
            model.insert("pricing_provenance".into(), json!({}));
            for field in [
                "pricing_updated_at",
                "pricing_last_attempt_at",
                "pricing_refresh_error",
            ] {
                model.insert(field.into(), Value::Null);
            }
        }
        if self.pricing_auto_update == Some(true)
            && model.get("pricing_auto_update") == Some(&Value::Bool(false))
        {
            model.insert("pricing_updated_at".into(), Value::Null);
            model.insert("pricing_last_attempt_at".into(), Value::Null);
        }
        if let Some(code) = &self.code {
            validate_code(code)?;
        }
        if let Some(name) = &self.llm_name {
            validate_label(name)?;
        }
        if let Some(label) = &self.label {
            validate_label(label)?;
        }
        if let Some(kind) = &self.resource_type
            && !matches!(kind.as_str(), "model" | "voice" | "preset" | "service")
        {
            return Err(provider_admin::invalid("Unknown model resource type"));
        }
        if let Some(Some(length)) = self.context_length
            && length <= 0
        {
            return Err(provider_admin::invalid("Context length must be positive"));
        }

        let primary = self
            .primary_capability
            .as_deref()
            .or_else(|| model.get("primary_capability").and_then(Value::as_str))
            .unwrap_or("chat")
            .to_owned();
        provider_resources::validate_capability(&primary)?;
        if creating || self.primary_capability.is_some() || self.service_capabilities.is_some() {
            let previous = model.get("service_capabilities").and_then(Value::as_array);
            let capabilities = self.service_capabilities.unwrap_or_else(|| {
                previous
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            });
            let mut merged = vec![primary.clone()];
            for capability in capabilities {
                provider_resources::validate_capability(&capability)?;
                if !merged.contains(&capability) {
                    merged.push(capability);
                }
            }
            model.insert("service_capabilities".into(), json!(merged));
        }
        let mut pricing = self.pricing.unwrap_or_else(|| {
            model
                .get("pricing")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default()
        });
        let mut provenance = model
            .get("pricing_provenance")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for ((key, field), value) in RATES.iter().copied().zip([
            self.cost_per_input_token,
            self.cost_per_cached_input_token,
            self.cost_per_output_token,
        ]) {
            if let Some(rate) = value {
                if rate.is_some_and(|rate| !rate.is_finite() || rate < 0.0) {
                    return Err(provider_admin::invalid(
                        "Model pricing must be non-negative",
                    ));
                }
                let rate = json!(rate);
                if model.get(field) != Some(&rate) {
                    provenance.remove(key);
                }
                if rate.is_null() {
                    pricing.remove(key);
                } else {
                    pricing.insert(key.into(), rate.clone());
                }
                model.insert(field.into(), rate);
            }
        }
        model.insert("pricing".into(), Value::Object(pricing));
        model.insert("pricing_provenance".into(), Value::Object(provenance));

        macro_rules! field {
            ($($name:ident),*) => { $(if let Some(value) = self.$name {
                model.insert(stringify!($name).into(), json!(value));
            })* };
        }
        field!(
            llm_provider_id,
            llm_name,
            code,
            label,
            resource_type,
            context_length,
            pricing_auto_update,
            is_subscription,
            input_text,
            input_image,
            input_file,
            input_video,
            input_audio,
            output_text,
            output_image,
            output_file,
            output_video,
            output_audio
        );
        model.insert("primary_capability".into(), json!(primary));
        if creating
            && ["llm_provider_id", "code", "llm_name", "label"]
                .iter()
                .any(|key| !model.contains_key(*key))
        {
            return Err(provider_admin::invalid(
                "A provider, model identifier, code and label are required",
            ));
        }
        Ok(())
    }

    fn fill_metadata(&mut self, metadata: &Value, local: bool) {
        if local {
            for rate in [
                &mut self.cost_per_input_token,
                &mut self.cost_per_cached_input_token,
                &mut self.cost_per_output_token,
            ] {
                if rate.flatten().is_none() {
                    *rate = Some(Some(0.0));
                }
            }
            return;
        }
        if self.pricing.as_ref().is_none_or(Map::is_empty) {
            self.pricing = metadata["pricing"].as_object().cloned();
        }
        for ((key, _), rate) in RATES.iter().zip([
            &mut self.cost_per_input_token,
            &mut self.cost_per_cached_input_token,
            &mut self.cost_per_output_token,
        ]) {
            if rate.flatten().is_none() {
                *rate = metadata["pricing"][*key]
                    .as_f64()
                    .filter(|value| *value >= 0.0)
                    .map(|value| Some(value));
            }
        }
        if self.context_length.flatten().is_none() {
            self.context_length = metadata["context_length"]
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .filter(|n| *n > 0)
                .map(Some);
        }
        for (field, value) in MODALITIES.iter().zip([
            &mut self.input_text,
            &mut self.input_image,
            &mut self.input_file,
            &mut self.input_video,
            &mut self.input_audio,
            &mut self.output_text,
            &mut self.output_image,
            &mut self.output_file,
            &mut self.output_video,
            &mut self.output_audio,
        ]) {
            if value.is_none() {
                *value = metadata["modalities"][*field].as_bool();
            }
        }
    }
}

fn validate_code(code: &str) -> Result<(), ApiError> {
    let code = code.as_bytes();
    if code.len() <= 100
        && code.first().is_some_and(u8::is_ascii_alphanumeric)
        && code
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(*c, b'_' | b'.' | b'-'))
    {
        return Ok(());
    }
    Err(provider_admin::invalid("Invalid model code"))
}

fn validate_label(name: &str) -> Result<(), ApiError> {
    if name.chars().count() > 200 {
        return Err(provider_admin::invalid("Model name or label is too long"));
    }
    Ok(())
}

fn selection(alias: &str) -> String {
    std::iter::once("id")
        .chain(MODELS.iter().copied())
        .chain(["created_at", "updated_at"])
        .map(|column| format!("{alias}.{column}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn not_found(id: i32, headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        crate::core::http::localized(
            headers,
            [
                &format!("LLM {id} not found"),
                &format!("Modèle LLM {id} introuvable"),
                &format!("LLM {id} not found"),
            ],
        )
        .to_owned(),
    )
}

// JSON projections from PostgreSQL use the connection offset and trim
// fractional zeros. Keep the date contract of the typed HTTP serializers.
pub(super) fn normalize_dates(row: &mut Value) -> Result<(), ApiError> {
    for field in [
        "created_at",
        "updated_at",
        "pricing_updated_at",
        "pricing_last_attempt_at",
    ] {
        if let Some(raw) = row[field].as_str() {
            let time = chrono::DateTime::parse_from_rfc3339(raw)
                .map_err(|_| ApiError::internal())?
                .with_timezone(&chrono::Utc);
            row[field] = crate::core::http::timestamp(&time, serde_json::value::Serializer)
                .map_err(|_| ApiError::internal())?;
        }
    }
    Ok(())
}

pub(super) async fn list(pool: &PgPool, provider_id: Option<i32>) -> Result<Vec<Value>, ApiError> {
    let fields = selection("l");
    let mut rows: Vec<Value> = sqlx::query_scalar(&format!(
        "SELECT to_jsonb(projected) FROM (SELECT {fields}, p.name AS provider_name
        FROM public.llms AS l JOIN public.llm_providers AS p ON p.id=l.llm_provider_id
        WHERE l.deleted_at IS NULL AND p.deleted_at IS NULL AND ($1::integer IS NULL OR p.id=$1)
        ORDER BY l.label, l.id) AS projected",
    ))
    .bind(provider_id)
    .fetch_all(pool)
    .await?;
    for row in &mut rows {
        normalize_dates(row)?;
    }
    Ok(rows)
}

pub(super) async fn read(
    pool: &PgPool,
    id: i32,
    headers: &axum::http::HeaderMap,
) -> Result<Value, ApiError> {
    let fields = selection("l");
    let mut row = sqlx::query_scalar(&format!(
        "SELECT to_jsonb(projected) FROM (SELECT {fields}, p.name AS provider_name
        FROM public.llms AS l JOIN public.llm_providers AS p ON p.id=l.llm_provider_id
        WHERE l.id=$1 AND l.deleted_at IS NULL AND p.deleted_at IS NULL) AS projected",
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| not_found(id, headers))?;
    normalize_dates(&mut row)?;
    Ok(row)
}

async fn lock_provider(connection: &mut PgConnection, id: i32) -> Result<String, ApiError> {
    sqlx::query_scalar(
        "SELECT provider_type FROM public.llm_providers WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(id)
    .fetch_optional(connection)
    .await?
    .ok_or_else(|| provider_admin::not_found(id))
}

fn validate_provider_model(
    model: &Map<String, Value>,
    provider_type: &str,
    signed: bool,
) -> Result<(), ApiError> {
    let (capability, error) = match (signed, provider_type) {
        (true, _) => ("chat", "This signed provider declares Chat models only"),
        (false, "decision") => ("decision", "This provider accepts decision models only"),
        _ => return Ok(()),
    };
    if model.get("resource_type") != Some(&json!("model"))
        || model.get("primary_capability") != Some(&json!(capability))
        || model.get("service_capabilities") != Some(&json!([capability]))
        || model.get("is_subscription") == Some(&Value::Bool(true))
    {
        return Err(provider_admin::invalid(error));
    }
    Ok(())
}

pub(super) async fn create(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    mut patch: ModelPatch,
) -> Result<Value, ApiError> {
    let provider_id = patch
        .llm_provider_id
        .ok_or_else(|| provider_admin::invalid("A provider is required"))?;
    let provider = provider_admin::read(&state.pool, provider_id).await?;
    if let Some(name) = &patch.llm_name {
        // Public metadata is best effort. A catalog outage cannot prevent configuring a model.
        let metadata = if provider.manages_models() {
            Value::Null
        } else {
            provider_resources::defaults(state, &provider, name).await
        };
        patch.fill_metadata(&metadata, provider.manages_models());
    }
    let mut model = json!({
        "pricing": {}, "pricing_provenance": {}, "pricing_auto_update": true,
        "is_subscription": false, "resource_type": "model",
    })
    .as_object()
    .cloned()
    .expect("object literal");
    for field in MODALITIES.iter().copied() {
        model.insert(
            field.into(),
            json!(matches!(field, "input_text" | "output_text")),
        );
    }
    patch.apply(&mut model, true)?;
    let mut tx = state.pool.begin().await?;
    if let Some(code) = provider.signed_code() {
        validate_provider_model(&model, &provider.provider_type, true)?;
        provider_signed::lock_writer(&mut tx, actor, headers, EDIT).await?;
        let current: (String, String) = sqlx::query_as(
            "SELECT provider_type,base_url FROM public.llm_providers WHERE id=$1 AND catalog_code=$2 AND deleted_at IS NULL FOR SHARE",
        ).bind(provider_id).bind(code).fetch_optional(&mut *tx).await?
            .ok_or_else(|| provider_admin::not_found(provider_id))?;
        if !provider_signed::resolve(&mut tx, code)
            .await?
            .is_some_and(|profile| {
                provider_signed::matches_connection(&profile, &current.0, &current.1)
            })
        {
            return Err(provider_signed::unavailable());
        }
    } else {
        actor.lock_grant(&mut tx, headers, EDIT).await?;
        let kind = lock_provider(&mut tx, provider_id).await?;
        validate_provider_model(&model, &kind, false)?;
    }
    let fields = selection("l");
    let values = MODELS.join(", ");
    let mut result = sqlx::query_scalar(&format!(
        "WITH changed AS (INSERT INTO public.llms ({values}, created_by)
        SELECT {values}, $2 FROM jsonb_populate_record(NULL::public.llms, $1)
        RETURNING *) SELECT to_jsonb(projected) FROM (SELECT {fields} FROM changed l) projected",
    ))
    .bind(Value::Object(model))
    .bind(actor.user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(provider_admin::conflict)?;
    normalize_dates(&mut result)?;
    crate::core::store::commit(tx, &state.pool, &["llms"]).await?;
    Ok(result)
}

pub(super) async fn update(
    pool: &PgPool,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
    patch: ModelPatch,
) -> Result<Value, ApiError> {
    let mut tx = pool.begin().await?;
    let provider_before_lock =
        lock_writer_for_model(&mut tx, actor, headers, id, patch.llm_provider_id).await?;
    if let Some(provider_id) = patch.llm_provider_id {
        lock_provider(&mut tx, provider_id).await?;
    }
    let fields = selection("l");
    let current: Value = sqlx::query_scalar(&format!(
        "SELECT to_jsonb(projected) FROM (SELECT {fields} FROM public.llms l
         WHERE l.id=$1 AND l.deleted_at IS NULL FOR UPDATE) projected",
    ))
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| not_found(id, headers))?;
    if current["llm_provider_id"] != provider_before_lock {
        return Err(provider_changed());
    }
    let mut model = current
        .as_object()
        .cloned()
        .ok_or_else(ApiError::internal)?;
    let target_provider: i32 = patch.llm_provider_id.unwrap_or(provider_before_lock);
    patch.apply(&mut model, false)?;
    let provider: Option<(Option<String>, String)> = sqlx::query_as(
        "SELECT catalog_code,provider_type FROM public.llm_providers WHERE id=$1 AND deleted_at IS NULL",
    )
    .bind(target_provider)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((catalog_code, provider_type)) = provider {
        let signed = catalog_code
            .as_deref()
            .is_some_and(provider_signed::is_signed_code);
        validate_provider_model(&model, &provider_type, signed)?;
    }
    let mut model = Value::Object(model);
    if model == current {
        normalize_dates(&mut model)?;
        tx.commit().await?;
        return Ok(model);
    }
    let assign = MODELS
        .iter()
        .map(|col| format!("{col}=p.{col}"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut result = sqlx::query_scalar(&format!(
        "WITH changed AS (UPDATE public.llms l SET {assign}, updated_at=now(), updated_by=$3
        FROM jsonb_populate_record(NULL::public.llms, $2) p WHERE l.id=$1 RETURNING l.*)
        SELECT to_jsonb(projected) FROM (SELECT {fields} FROM changed l) projected",
    ))
    .bind(id)
    .bind(model)
    .bind(actor.user.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(provider_admin::conflict)?;
    normalize_dates(&mut result)?;
    crate::core::store::commit(tx, pool, &["llms"]).await?;
    Ok(result)
}

fn provider_changed() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "The model provider changed during configuration",
    )
}

async fn lock_writer_for_model(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
    target_provider: Option<i32>,
) -> Result<i32, ApiError> {
    let (source, source_code, target_code): (i32, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT m.llm_provider_id, source.catalog_code, target.catalog_code
         FROM public.llms m
         JOIN public.llm_providers source ON source.id=m.llm_provider_id
         LEFT JOIN public.llm_providers target ON target.id=$2
         WHERE m.id=$1 AND m.deleted_at IS NULL",
    )
    .bind(id)
    .bind(target_provider)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| not_found(id, headers))?;
    if source_code
        .as_deref()
        .is_some_and(provider_signed::is_signed_code)
        || target_code
            .as_deref()
            .is_some_and(provider_signed::is_signed_code)
    {
        provider_signed::lock_writer(tx, actor, headers, EDIT).await?;
    } else {
        actor.lock_grant(tx, headers, EDIT).await?;
    }
    Ok(source)
}

pub(super) async fn delete(
    pool: &PgPool,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
) -> Result<(), ApiError> {
    let mut tx = pool.begin().await?;
    let provider_before_lock = lock_writer_for_model(&mut tx, actor, headers, id, None).await?;
    let current_provider: i32 = sqlx::query_scalar(
        "SELECT llm_provider_id FROM public.llms WHERE id=$1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| not_found(id, headers))?;
    if current_provider != provider_before_lock {
        return Err(provider_changed());
    }
    soft_delete(&mut tx, actor.user.id, &[id]).await?;
    crate::core::store::commit(tx, pool, &["llms", "llm_profiles", "agents"]).await?;
    Ok(())
}

pub(super) async fn soft_delete(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    ids: &[i32],
) -> Result<(), ApiError> {
    if ids.is_empty() {
        return Ok(());
    }
    // Preserve historical calls and identity while removing all live profile/voice pointers.
    sqlx::query(
        "UPDATE public.user_llm_preferences SET voice_llm_id=NULL, voice_mode='tts',
        voice_code=NULL WHERE voice_llm_id=ANY($1)",
    )
    .bind(ids)
    .execute(&mut **tx)
    .await?;
    // One profile may reference a model in several slots. Clear those slots
    // together, without rewriting the same profile once per reference.
    let fields = profile_selection::model_columns().collect::<Vec<_>>();
    let assignments = fields.iter()
        .map(|field| format!("{field}=CASE WHEN {field}=ANY($1) THEN NULL ELSE {field} END"))
        .collect::<Vec<_>>().join(", ");
    sqlx::query(&format!(
        "UPDATE public.llm_profiles SET {assignments},updated_at=now()
         WHERE ARRAY[{}] && $1::integer[]", fields.join(", "),
    ))
    .bind(ids)
    .execute(&mut **tx)
    .await?;
    crate::app::agent::clear_model_voices(tx, ids).await?;
    sqlx::query("UPDATE public.llms SET deleted_at=now(), deleted_by=$2 WHERE id=ANY($1)")
        .bind(ids)
        .bind(actor)
        .execute(&mut **tx)
        .await?;
    Ok(())
}
