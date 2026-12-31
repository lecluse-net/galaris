use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgConnection, PgPool};

use crate::core::params;

mod locked;
pub(crate) use super::discovery::{evaluation_models, evaluation_models_in, profile_options, speech_options};
pub(crate) use locked::{
    TextModel, lock_capability, lock_current_profile_id,
    lock_low_model_available, lock_model_binding, lock_profiles, lock_text_model, lock_tier,
    lock_model_accepts_image, model_accepts_image, lock_external_executor,
};

pub(crate) const CURRENT_PROFILE_PARAM: &str = "llm_profile_id";

/// A standalone request attributed to an agent requires current management,
/// even if the request was prepared before a transfer or an archive.
pub(crate) async fn lock_direct_agent(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    requester: i32,
    role: Option<i32>,
    agent: i32,
) -> Result<bool, sqlx::Error> {
    let global =
        crate::core::authorize::lock_any(tx, requester, role, &["AGENT_MANAGE_ALL"]).await?;
    Ok(crate::app::agent::lock_requester_driver(tx, agent, requester, global)
        .await?
        .is_some())
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct StandaloneProfileSelection {
    pub reasoning_effort: Option<String>,
    pub fallback: Option<FallbackModel>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(crate) struct FallbackModel {
    pub profile_id: i32,
    pub llm_id: i32,
    pub reasoning_effort: Option<String>,
}

#[derive(Clone, Copy)]
struct ModelField {
    model: &'static str,
    effort: Option<&'static str>,
}

impl ModelField {
    const fn new(model: &'static str, effort: Option<&'static str>) -> Self {
        Self { model, effort }
    }
}

const DECISION: ModelField = ModelField::new("decision_llm_id", None);
const ULTRA_LOW: ModelField = ModelField::new(
    "text_ultra_low_llm_id",
    Some("text_ultra_low_reasoning_effort"),
);
const LOW: ModelField = ModelField::new("text_low_llm_id", Some("text_low_reasoning_effort"));
const STANDARD: ModelField = ModelField::new(
    "text_standard_llm_id",
    Some("text_standard_reasoning_effort"),
);
const HIGH: ModelField = ModelField::new("text_high_llm_id", Some("text_high_reasoning_effort"));

// Match model_usages.ALL. Its order breaks ties when one model fills several usages.
const MODEL_FIELDS: [ModelField; 14] = [
    DECISION,
    ULTRA_LOW,
    LOW,
    STANDARD,
    HIGH,
    ModelField::new("vision_llm_id", None),
    ModelField::new("document_llm_id", None),
    ModelField::new("audio_llm_id", None),
    ModelField::new("video_llm_id", None),
    ModelField::new("sound_generation_llm_id", None),
    ModelField::new("music_generation_llm_id", None),
    ModelField::new("image_llm_id", None),
    ModelField::new("transcription_llm_id", None),
    ModelField::new("vector_llm_id", None),
];

pub(crate) fn model_columns() -> impl Iterator<Item = &'static str> {
    MODEL_FIELDS.into_iter().map(|field| field.model)
}

fn preferred_usage(purpose: &str) -> Option<ModelField> {
    match purpose {
        "conversation.text" | "conversation.audio" | "agent.dispatch" => Some(LOW),
        "agent.exec" | "conversation.work_objective" | "process.exec" => Some(STANDARD),
        "agent.planning" | "agent.synthesis" | "agent.planning_recovery" => Some(HIGH),
        "goal.tracking" => Some(DECISION),
        purpose if purpose.starts_with("dream.") => Some(ULTRA_LOW),
        _ => None,
    }
}

fn chat_proxy_tier(selector: &str) -> Option<ModelField> {
    let normalized = selector.to_ascii_lowercase().replace(['_', ' '], "-");
    let alias = |word| match word {
        "ultra-low" | "haiku" => Some(ULTRA_LOW),
        "low" | "sonnet" | "luna" => Some(LOW),
        "standard" | "opus" | "terra" => Some(STANDARD),
        "high" | "fable" | "sol" => Some(HIGH),
        _ => None,
    };
    alias(&normalized).or_else(|| normalized.split('-').find_map(alias))
}

pub(crate) struct ChatProxySelection {
    pub id: i32,
    pub provider_active: Option<bool>,
    pub reasoning_effort: Option<String>,
}

/// A selector from the public profile catalogue. No concrete model-code,
/// current-profile or alternate-tier fallback is valid on this surface.
pub(crate) struct ProfileChatSelector<'a> {
    code: &'a str,
    field: ModelField,
}

impl<'a> ProfileChatSelector<'a> {
    pub(crate) fn parse(value: &'a str) -> Option<Self> {
        if value.contains('\0') || value.chars().count() > 300 {
            return None;
        }
        let (code, tier) = value.split_once('/')?;
        let field = match tier {
            "text/ultra-low" => ULTRA_LOW,
            "text/low" => LOW,
            "text/standard" | "text/default" => STANDARD,
            "text/high" => HIGH,
            _ => return None,
        };
        Some(Self { code, field })
    }

    pub(crate) async fn resolve(
        self,
        pool: &PgPool,
    ) -> Result<Option<ChatProxySelection>, sqlx::Error> {
        // Both identifiers are constants selected by the tier parser.
        let row: Option<(i32, Option<String>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT m.id, p.{} FROM public.llm_profiles p
             JOIN public.llms m ON m.id=p.{} AND m.deleted_at IS NULL
             JOIN public.llm_providers c ON c.id=m.llm_provider_id AND c.deleted_at IS NULL
                AND (c.is_active OR c.catalog_code=$2)
             WHERE p.code=$1 AND (m.primary_capability='chat' OR m.service_capabilities ? 'chat')",
            self.field.effort.expect("text tier"), self.field.model,
        )))
        .bind(self.code)
        .bind(crate::modules::SUBSCRIPTION.code)
        .fetch_optional(pool)
        .await?;
        Ok(row.map(|(id, effort)| ChatProxySelection {
            id,
            provider_active: Some(true),
            reasoning_effort: normalized_profile_effort(effort.as_deref()),
        }))
    }
}

/// A saved code has priority over text aliases and the legacy numeric form.
/// Only the currently selected profile supplies a human request's alias.
pub(crate) async fn resolve_chat_proxy_model(
    pool: &PgPool,
    selector: &str,
    exact_id: bool,
) -> Result<Option<ChatProxySelection>, sqlx::Error> {
    let numeric = selector.strip_prefix("llm-").unwrap_or(selector)
        .parse::<i32>().ok().filter(|id| *id > 0);
    if exact_id && numeric.is_none() {
        return Ok(None);
    }
    let code = (!exact_id).then_some(selector);
    let query = sqlx::query_as::<_, (i32, Option<bool>)>(
        "SELECT m.id, (p.is_active OR p.catalog_code IS NOT DISTINCT FROM $3)
         FROM public.llms m
         LEFT JOIN public.llm_providers p ON p.id=m.llm_provider_id AND p.deleted_at IS NULL
         WHERE m.deleted_at IS NULL AND (m.code=$1 OR m.id=$2)
         ORDER BY (m.code=$1) DESC LIMIT 1",
    )
    .bind(code)
    .bind(numeric)
    .bind(crate::modules::SUBSCRIPTION.code);
    let direct = |(id, provider_active)| ChatProxySelection {
        id,
        provider_active,
        reasoning_effort: None,
    };
    // A numeric selector cannot name a tier. Direct lookups need just the
    // statement snapshot. An alias also depends on the current profile pointer.
    let Some(field) = code.and_then(chat_proxy_tier) else {
        return Ok(query.fetch_optional(pool).await?.map(direct));
    };
    let mut tx = pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    let matched = if let Some(row) = query.fetch_optional(&mut *tx).await? {
        Some(direct(row))
    } else if let Some(profile) = current_profile_id(&mut tx).await? {
        sqlx::query_as::<_, (i32, Option<bool>, Option<String>)>(sqlx::AssertSqlSafe(format!(
            "SELECT m.id,(p.is_active OR p.catalog_code IS NOT DISTINCT FROM $2),f.{}
             FROM public.llm_profiles f JOIN public.llms m ON m.id=f.{} AND m.deleted_at IS NULL
             LEFT JOIN public.llm_providers p ON p.id=m.llm_provider_id AND p.deleted_at IS NULL
             WHERE f.id=$1",
            field.effort.expect("text tier"), field.model,
        )))
        .bind(profile)
        .bind(crate::modules::SUBSCRIPTION.code)
        .fetch_optional(&mut *tx)
        .await?
        .map(|(id, provider_active, effort)| ChatProxySelection {
            id,
            provider_active,
            reasoning_effort: normalized_profile_effort(effort.as_deref()),
        })
    } else {
        None
    };
    tx.commit().await?;
    Ok(matched)
}

/// Public agent profile projection, without provider credentials or fallback.
pub(crate) async fn executor_label(
    db: &mut PgConnection,
    profile: Option<i32>,
) -> Result<Option<(String, String)>, sqlx::Error> {
    let selected = match profile {
        Some(id) => Some(id),
        None => current_profile_id(db).await?,
    };
    sqlx::query_as(
        "SELECT model.label, model.llm_name FROM public.llm_profiles profile
         JOIN public.llms model ON model.id=profile.text_standard_llm_id
         WHERE profile.id=$1 AND model.deleted_at IS NULL FOR SHARE OF profile,model",
    )
    .bind(selected)
    .fetch_optional(db)
    .await
}

pub(crate) async fn current_profile_id(
    connection: &mut PgConnection,
) -> Result<Option<i32>, sqlx::Error> {
    Ok(params::stored_value_in(connection, CURRENT_PROFILE_PARAM)
        .await?
        .and_then(|value| value.trim().parse::<i32>().ok()))
}

#[derive(sqlx::FromRow)]
struct Profile {
    fields: Value,
}

impl Profile {
    fn model_id(&self, field: ModelField) -> Option<i32> {
        self.fields[field.model]
            .as_i64()
            .and_then(|id| i32::try_from(id).ok())
    }

    fn reasoning_effort(&self, field: ModelField) -> Option<String> {
        normalized_profile_effort(self.fields[field.effort?].as_str())
    }
}

pub(crate) fn normalized_profile_effort(value: Option<&str>) -> Option<String> {
    let value = value?.trim().to_ascii_lowercase();
    match value.as_str() {
        "minimal" => Some("low".to_owned()),
        "none" | "low" | "medium" | "high" | "xhigh" | "max" => Some(value),
        _ => None,
    }
}

pub(crate) async fn process_tier(
    db: &mut PgConnection,
    profile: Option<i32>,
    tier: &str,
) -> Result<Option<FallbackModel>, sqlx::Error> {
    let Some(field) = [ULTRA_LOW, LOW, STANDARD, HIGH]
        .into_iter()
        .find(|f| f.model == tier)
    else {
        return Ok(None);
    };
    let id = match profile {
        Some(id) => id,
        None => {
            let Some(id) = current_profile_id(db).await? else {
                return Ok(None);
            };
            id
        }
    };
    let (model, reasoning_effort) = locked::field(db, Some(id), field).await?;
    Ok(model.map(|llm_id| FallbackModel {
        profile_id: id,
        llm_id,
        reasoning_effort,
    }))
}

/// Read the Dream slot and its alternate from the same profile snapshot.
pub(crate) async fn resolve_summary_model(
    pool: &PgPool,
    agent_id: Option<i32>,
    purpose: &str,
) -> Result<Option<(i32, StandaloneProfileSelection)>, sqlx::Error> {
    let row = sqlx::query_as::<_, (i32, Option<String>, Option<i32>, Option<i32>, Option<String>)>(
        "SELECT l.id,p.text_ultra_low_reasoning_effort,f.id,alternate.id,f.text_ultra_low_reasoning_effort
         FROM (VALUES ($1::integer)) AS requested(agent)
         LEFT JOIN public.agents a ON a.id=requested.agent AND a.deleted_at IS NULL
         JOIN public.llm_profiles p ON p.id=coalesce(a.profile_id,
             (SELECT CASE WHEN pg_input_is_valid(btrim(value), 'integer')
                          THEN btrim(value)::integer END FROM public.params WHERE name=$2))
         JOIN public.llms l ON l.id=p.text_ultra_low_llm_id AND l.deleted_at IS NULL
         LEFT JOIN public.llm_profiles f ON a.id IS NOT NULL AND $3 AND f.id<>p.id
              AND (f.id=a.fallback_profile_id OR (a.fallback_profile_id IS NULL AND f.is_default_fallback))
         LEFT JOIN public.llms alternate ON alternate.id=f.text_ultra_low_llm_id
              AND alternate.deleted_at IS NULL AND alternate.id<>l.id
         WHERE requested.agent IS NULL OR a.id IS NOT NULL",
    )
    .bind(agent_id)
    .bind(CURRENT_PROFILE_PARAM)
    .bind(!purpose.starts_with("lab."))
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(model, effort, profile, alternate, alternate_effort)| {
        let fallback = profile.zip(alternate).map(|(profile_id, llm_id)| FallbackModel {
            profile_id,
            llm_id,
            reasoning_effort: normalized_profile_effort(alternate_effort.as_deref()),
        });
        (model, StandaloneProfileSelection {
            reasoning_effort: normalized_profile_effort(effort.as_deref()),
            fallback,
        })
    }))
}

/// Distinguish an empty Goal Decision slot from an unavailable configured model.
/// The caller keeps this transaction open through its state transition.
pub(crate) async fn goal_decision_declared(
    db: &mut PgConnection,
    agent_id: i32,
) -> Result<bool, sqlx::Error> {
    Ok(goal_decision_model_id(db, agent_id).await?.is_some())
}

pub(crate) async fn effective_goal_profile_id(
    db: &mut PgConnection,
    agent_id: i32,
    lock: bool,
) -> Result<Option<i32>, sqlx::Error> {
    let profile = if lock {
        crate::app::agent::lock_profile_in(db, agent_id, None).await?
    } else {
        crate::app::agent::profile_in(db, agent_id).await?
    }
    .ok_or(sqlx::Error::RowNotFound)?;
    let profile = match profile {
        Some(profile) => profile,
        None => {
            let current = if lock {
                locked::current_value(db).await?
            } else {
                params::stored_value_in(db, CURRENT_PROFILE_PARAM).await?
            };
            let Some(current) = current else {
                return Ok(None);
            };
            if current.trim().is_empty() {
                return Ok(None);
            }
            current
                .trim()
                .parse::<i32>()
                .ok()
                .filter(|&id| id > 0)
                .ok_or_else(|| {
                    sqlx::Error::Protocol("Invalid current LLM profile identifier".into())
                })?
        }
    };
    Ok(Some(profile))
}

/// A Memory similarity match can only request a merge when both a
/// decision model and its Dream text companion are configured.
pub(crate) async fn has_memory_duplicate_decision(
    db: &mut PgConnection,
    agent_id: i32,
) -> Result<bool, sqlx::Error> {
    let Some(profile) = effective_goal_profile_id(db, agent_id, true).await? else {
        return Ok(false);
    };
    sqlx::query_scalar(
        "SELECT decision_llm_id IS NOT NULL AND text_ultra_low_llm_id IS NOT NULL
         FROM public.llm_profiles WHERE id=$1 FOR SHARE",
    )
    .bind(profile)
    .fetch_one(db)
    .await
}

pub(crate) async fn goal_decision_model_id(
    db: &mut PgConnection,
    agent_id: i32,
) -> Result<Option<i32>, sqlx::Error> {
    let Some(profile) = effective_goal_profile_id(db, agent_id, true).await? else {
        return Ok(None);
    };
    let model: Option<i32> =
        sqlx::query_scalar("SELECT decision_llm_id FROM public.llm_profiles WHERE id=$1 FOR SHARE")
            .bind(profile)
            .fetch_one(&mut *db)
            .await?;
    let Some(model) = model else {
        return Ok(None);
    };
    let decision: bool = sqlx::query_scalar(
        "SELECT primary_capability='decision' OR service_capabilities ? 'decision'
         FROM public.llms WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(model)
    .fetch_one(db)
    .await?;
    if !decision {
        return Err(sqlx::Error::Protocol(
            "The configured Goal model does not expose Decision".into(),
        ));
    }
    Ok(Some(model))
}

/// Resolve the same standalone profile settings as Python after the caller has
/// authorized the Agent scope. Execution keeps the result from this admission.
pub(crate) async fn resolve_standalone(
    pool: &PgPool,
    agent_id: Option<i32>,
    primary_llm_id: i32,
    model_field: Option<&str>,
    purpose: &str,
    allow_profile_fallback: bool,
) -> Result<StandaloneProfileSelection, sqlx::Error> {
    if model_field.is_none()
        && (agent_id.is_none() || !allow_profile_fallback || purpose.starts_with("lab."))
    {
        return Ok(StandaloneProfileSelection::default());
    }
    let mut transaction = pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    let selection = resolve(
        &mut transaction,
        agent_id,
        primary_llm_id,
        model_field,
        purpose,
        allow_profile_fallback,
    )
    .await?;
    transaction.commit().await?;
    Ok(selection)
}

/// Freeze the alternate for the already admitted low-tier Chat model.
pub(crate) async fn resolve_chat_fallback_in(
    connection: &mut PgConnection,
    agent_id: i32,
    primary_llm_id: i32,
) -> Result<Option<FallbackModel>, sqlx::Error> {
    Ok(resolve(
        connection,
        Some(agent_id),
        primary_llm_id,
        Some(LOW.model),
        "conversation.text",
        true,
    )
    .await?
    .fallback)
}

/// Freeze only the same configured usage, even when multiple slots use
/// the same model. A decision service owns its own fallback policy.
pub(crate) async fn resolve_work_fallback_in(
    connection: &mut PgConnection,
    agent_id: i32,
    primary_llm_id: i32,
    purpose: &str,
    executor_effort: Option<&str>,
) -> Result<Option<FallbackModel>, sqlx::Error> {
    let field = match (purpose, executor_effort) {
        ("agent.exec", Some("high")) => HIGH,
        _ => match preferred_usage(purpose) {
            Some(field) => field,
            None => return Ok(None),
        },
    };
    Ok(resolve(
        connection,
        Some(agent_id),
        primary_llm_id,
        Some(field.model),
        purpose,
        true,
    )
    .await?
    .fallback)
}

async fn resolve(
    connection: &mut PgConnection,
    agent_id: Option<i32>,
    primary_llm_id: i32,
    model_field: Option<&str>,
    purpose: &str,
    allow_profile_fallback: bool,
) -> Result<StandaloneProfileSelection, sqlx::Error> {
    let explicit = model_field.and_then(|name| {
        MODEL_FIELDS
            .iter()
            .find(|field| field.model == name)
            .copied()
    });
    let can_fallback = allow_profile_fallback
        && agent_id.is_some()
        && !purpose.starts_with("lab.")
        && (model_field.is_none() || explicit.is_some());
    let mut result = StandaloneProfileSelection::default();
    if !can_fallback && explicit.and_then(|field| field.effort).is_none() {
        return Ok(result);
    }

    let (profile_id, fallback_profile_id) = match agent_id {
        None => (None, None),
        Some(id) => {
            let Some(profiles) = crate::app::agent::profiles_in(connection, id).await? else {
                return Ok(result);
            };
            profiles
        }
    };
    let primary_id = match profile_id {
        Some(id) => Some(id),
        None => current_profile_id(connection).await?,
    };
    let Some(primary_id) = primary_id else {
        return Ok(result);
    };
    let Some(primary) = sqlx::query_as::<_, Profile>("SELECT to_jsonb(p) AS fields FROM public.llm_profiles p WHERE id=$1")
        .bind(primary_id)
        .fetch_optional(&mut *connection)
        .await? else {
        return Ok(result);
    };
    result.reasoning_effort = explicit.and_then(|field| primary.reasoning_effort(field));
    if !can_fallback {
        return Ok(result);
    }
    let effective = explicit.or_else(|| {
        preferred_usage(purpose)
            .into_iter()
            .chain(MODEL_FIELDS)
            .find(|&field| primary.model_id(field) == Some(primary_llm_id))
    });
    let Some(field) = effective.filter(|&field| primary.model_id(field) == Some(primary_llm_id))
    else {
        return Ok(result);
    };
    result.fallback = resolve_fallback(
        connection,
        primary_id,
        primary_llm_id,
        fallback_profile_id,
        field,
    )
    .await?;
    Ok(result)
}

async fn resolve_fallback(
    connection: &mut PgConnection,
    primary_profile_id: i32,
    primary_llm_id: i32,
    fallback_profile_id: Option<i32>,
    field: ModelField,
) -> Result<Option<FallbackModel>, sqlx::Error> {
    let effort = field.effort.map(|column| format!("p.{column}")).unwrap_or_else(|| "NULL::text".into());
    let row = sqlx::query_as::<_, (i32, i32, Option<String>)>(sqlx::AssertSqlSafe(format!(
        "SELECT p.id,m.id,{effort}
         FROM public.llm_profiles p JOIN public.llms m ON m.id=p.{} AND m.deleted_at IS NULL
         WHERE (p.id=$1 OR ($1::integer IS NULL AND p.is_default_fallback))
           AND p.id<>$2 AND m.id<>$3",
        field.model,
    )))
    .bind(fallback_profile_id)
    .bind(primary_profile_id)
    .bind(primary_llm_id)
    .fetch_optional(connection)
    .await?;
    Ok(row.map(|(profile_id, llm_id, effort)| FallbackModel {
        profile_id,
        llm_id,
        reasoning_effort: normalized_profile_effort(effort.as_deref()),
    }))
}

#[cfg(test)]
#[path = "tests/profile_selection/mod.rs"]
mod tests;

/// Public profile labels used when rendering managed agents in one statement.
pub(crate) const PROFILE_LABELS: &str = "SELECT id, label FROM public.llm_profiles";

/// Keep the profile and both model labels in one statement for Work analysis.
pub(crate) async fn lock_analysis_profile(
    db: &mut PgConnection,
    id: i32,
    default: Option<i32>,
) -> Result<Value, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object('personality',a.personality,'job_title',a.job_title,
           'job_description',a.job_description,
           'standard_model',CASE WHEN s.id IS NOT NULL THEN jsonb_build_object('id',s.id,'label',s.label,'model',s.llm_name) END,
           'high_model',CASE WHEN h.id IS NOT NULL THEN jsonb_build_object('id',h.id,'label',h.label,'model',h.llm_name) END)
         FROM public.agents a LEFT JOIN public.llm_profiles p ON p.id=coalesce(a.profile_id,$2)
         LEFT JOIN public.llms s ON s.id=p.text_standard_llm_id
         LEFT JOIN public.llms h ON h.id=coalesce(p.text_high_llm_id,p.text_standard_llm_id)
         WHERE a.id=$1 AND a.deleted_at IS NULL FOR SHARE OF a",
    )
    .bind(id)
    .bind(default)
    .fetch_one(db)
    .await
}
