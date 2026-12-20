//! Admission reads share the caller's transaction. No discovery cache may
//! supply a capability, model binding or current setting for an effect.
use super::{
    CURRENT_PROFILE_PARAM, DECISION, HIGH, LOW, ModelField, STANDARD, ULTRA_LOW,
    normalized_profile_effort, params,
};
use serde_json::Value;
use sqlx::PgConnection;

pub(super) async fn current_value(db: &mut PgConnection) -> Result<Option<String>, sqlx::Error> {
    Ok(params::lock_stored_values(db, &[CURRENT_PROFILE_PARAM])
        .await?
        .remove(CURRENT_PROFILE_PARAM)
        .flatten())
}

pub(crate) async fn lock_current_profile_id(
    db: &mut PgConnection,
) -> Result<Option<i32>, sqlx::Error> {
    Ok(current_value(db)
        .await?
        .and_then(|value| value.trim().parse::<i32>().ok()))
}

pub(crate) async fn lock_profiles(
    db: &mut PgConnection,
    ids: &[i32],
) -> Result<Vec<i32>, sqlx::Error> {
    sqlx::query_scalar("SELECT id FROM public.llm_profiles WHERE id=ANY($1) ORDER BY id FOR SHARE")
        .bind(ids)
        .fetch_all(db)
        .await
}

pub(crate) async fn lock_capability(
    db: &mut PgConnection,
    model: i32,
    capability: &str,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT id FROM public.llms WHERE id=$1 AND deleted_at IS NULL
           AND service_capabilities ? $2 FOR SHARE",
    )
    .bind(model)
    .bind(capability)
    .fetch_optional(db)
    .await
}

/// The effort remains meaningful when a caller supplies its own model.
pub(crate) async fn lock_tier(
    db: &mut PgConnection,
    profile: Option<i32>,
    tier: &str,
) -> Result<(Option<i32>, Option<String>), sqlx::Error> {
    let selected = match tier {
        "decision" => DECISION,
        "ultra_low" => ULTRA_LOW,
        "low" => LOW,
        "standard" => STANDARD,
        "high" => HIGH,
        _ => return Err(sqlx::Error::Protocol("Unknown model tier".into())),
    };
    field(db, profile, selected).await
}

pub(super) async fn field(
    db: &mut PgConnection,
    profile: Option<i32>,
    selected: ModelField,
) -> Result<(Option<i32>, Option<String>), sqlx::Error> {
    let Some(profile) = profile else {
        return Ok((None, None));
    };
    // Both column names are constants in the profile contract.
    let (model, effort) = sqlx::query_as::<_, (Option<i32>, Option<String>)>(&format!(
        "SELECT {}, {} FROM public.llm_profiles WHERE id=$1 FOR SHARE",
        selected.model,
        selected.effort.unwrap_or("NULL::text"),
    ))
    .bind(profile)
    .fetch_optional(db)
    .await?
    .unwrap_or_default();
    Ok((model, normalized_profile_effort(effort.as_deref())))
}

pub(crate) async fn lock_low_model_available(
    db: &mut PgConnection,
    profile: Option<i32>,
) -> Result<bool, sqlx::Error> {
    Ok(field(db, profile, LOW).await?.0.is_some())
}

pub(crate) async fn model_accepts_image(
    db: &mut PgConnection,
    model: i32,
) -> Result<bool, sqlx::Error> {
    accepts_image(db, model, false).await
}

pub(crate) async fn lock_model_accepts_image(
    db: &mut PgConnection,
    model: i32,
) -> Result<bool, sqlx::Error> {
    accepts_image(db, model, true).await
}

async fn accepts_image(
    db: &mut PgConnection,
    model: i32,
    shared: bool,
) -> Result<bool, sqlx::Error> {
    let lock = if shared { "FOR SHARE" } else { "" };
    Ok(sqlx::query_scalar(&format!(
        "SELECT input_image FROM public.llms WHERE id=$1 AND deleted_at IS NULL {lock}",
    ))
    .bind(model)
    .fetch_optional(db)
    .await?
    .unwrap_or(false))
}

#[derive(sqlx::FromRow)]
pub(crate) struct TextModel {
    pub(crate) id: i32,
    pub(crate) code: String,
    pub(crate) reasoning_effort: Option<String>,
    pub(crate) input_image: bool,
}

pub(crate) async fn lock_text_model(
    db: &mut PgConnection,
    profile: i32,
    standard: bool,
) -> Result<Option<TextModel>, sqlx::Error> {
    sqlx::query_as(
        "SELECT m.id, m.code, (m.deleted_at IS NULL AND m.input_image) AS input_image,
                CASE WHEN $2 THEN p.text_standard_reasoning_effort
                     ELSE p.text_low_reasoning_effort END AS reasoning_effort
         FROM public.llm_profiles p JOIN public.llms m
           ON m.id = CASE WHEN $2 THEN p.text_standard_llm_id ELSE p.text_low_llm_id END
         WHERE p.id=$1 AND m.resource_type='model' AND m.input_text AND m.output_text
         FOR SHARE OF p,m",
    )
    .bind(profile)
    .bind(standard)
    .fetch_optional(db)
    .await
}

pub(crate) async fn lock_deep_provider(
    db: &mut PgConnection,
    model: i32,
    requester: i32,
) -> Result<Option<(String, Option<String>, bool)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT p.provider_type, p.catalog_code, NULLIF(p.api_key, '') IS NOT NULL
         FROM public.llms m JOIN public.llm_providers p ON p.id=m.llm_provider_id
         WHERE m.id=$1 AND m.deleted_at IS NULL AND NOT m.is_subscription
           AND p.deleted_at IS NULL AND p.is_active AND NULLIF(p.oauth_credentials, '') IS NULL
           AND (p.user_id IS NULL OR p.user_id=$2) FOR SHARE OF p",
    )
    .bind(model)
    .bind(requester)
    .fetch_optional(db)
    .await
}

/// Lab snapshots persist the fingerprint of the second object, never its
/// private endpoint or configuration. Legacy formats omit the catalog code.
pub(crate) async fn lock_model_binding(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<(Value, Value, bool, bool)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT jsonb_build_object('id',m.id,'code',m.code,'label',m.label,
                    'model',m.llm_name,'provider',p.name),
                jsonb_build_object('model',m.llm_name,'provider',p.id,'endpoint',p.base_url,
                    'catalog_code',p.catalog_code,'configuration',p.configuration,
                    'capabilities',m.service_capabilities),
                m.service_capabilities ? 'chat',m.service_capabilities ? 'decision'
         FROM public.llms m JOIN public.llm_providers p ON p.id=m.llm_provider_id
         WHERE m.id=$1 AND m.deleted_at IS NULL AND p.deleted_at IS NULL
         FOR SHARE OF m,p",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// Pin the standard model selected for a passthrough harness. A missing or
/// private model cannot fall back to the endpoint's configured alias.
pub(crate) async fn lock_external_executor(
    db: &mut PgConnection,
    profile: Option<i32>,
    owner: i32,
) -> Result<Option<(i32, i32, String)>, sqlx::Error> {
    let profile = match profile {
        Some(id) => Some(id),
        None => super::current_profile_id(db).await?,
    };
    sqlx::query_as(
        "SELECT p.id,m.id,m.code FROM public.llm_profiles p
         JOIN public.llms m ON m.id=p.text_standard_llm_id
         JOIN public.llm_providers provider ON provider.id=m.llm_provider_id
         WHERE p.id=$1 AND m.deleted_at IS NULL AND m.resource_type='model'
           AND m.input_text AND m.output_text AND btrim(m.code)<>''
           AND provider.deleted_at IS NULL AND provider.is_active
           AND (provider.user_id IS NULL OR provider.user_id=$2)
         FOR SHARE OF p,m,provider",
    )
    .bind(profile)
    .bind(owner)
    .fetch_optional(db)
    .await
}
