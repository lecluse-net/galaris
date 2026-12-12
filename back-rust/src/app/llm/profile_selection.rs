use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{PgConnection, PgPool};

use crate::app::harness::contracts::InferenceRequest;

pub(super) const CURRENT_PROFILE_PARAM: &str = "llm_profile_id";

/// A standalone request attributed to an agent requires current management,
/// even if the request was prepared before a transfer or an archive.
pub(super) async fn lock_direct_agent(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    requester: i32,
    role: Option<i32>,
    agent: i32,
) -> Result<bool, sqlx::Error> {
    let global =
        crate::core::authorize::lock_any(tx, requester, role, &["AGENT_MANAGE_ALL"]).await?;
    Ok(sqlx::query_scalar::<_, bool>(
        "SELECT true FROM public.agents a JOIN public.users u ON u.id=$2 AND u.is_active
         WHERE a.id=$1 AND a.deleted_at IS NULL AND (a.user_id=u.id OR $3)
         FOR SHARE OF a,u",
    )
    .bind(agent)
    .bind(requester)
    .bind(global)
    .fetch_optional(&mut **tx)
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

impl FallbackModel {
    pub(crate) fn apply_to(&self, request: &mut InferenceRequest) {
        request.llm_id = self.llm_id;
        self.apply_parameters(&mut request.parameters.additional);
    }

    pub(crate) fn apply_parameters(&self, settings: &mut Map<String, Value>) {
        for key in [
            "reasoning_effort",
            "openai_reasoning_effort",
            "openai_store",
            "openai_reasoning_context",
            "openai_send_reasoning_ids",
            "openai_reasoning_summary",
            "openai_previous_response_id",
        ] {
            settings.remove(key);
        }
        if let Some(effort) = &self.reasoning_effort {
            settings.insert("reasoning_effort".into(), Value::String(effort.clone()));
        }
    }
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
const MODEL_FIELDS: [ModelField; 15] = [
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
    ModelField::new("video_generation_llm_id", None),
    ModelField::new("image_llm_id", None),
    ModelField::new("transcription_llm_id", None),
    ModelField::new("vector_llm_id", None),
];

pub(super) fn model_columns() -> impl Iterator<Item = &'static str> {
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

pub(super) struct ChatProxySelection {
    pub id: i32,
    pub provider_active: Option<bool>,
    pub reasoning_effort: Option<String>,
}

/// A selector from the public profile catalogue. No concrete model-code,
/// current-profile or alternate-tier fallback is valid on this surface.
pub(super) struct ProfileChatSelector<'a> {
    code: &'a str,
    field: ModelField,
}

impl<'a> ProfileChatSelector<'a> {
    pub(super) fn parse(value: &'a str) -> Option<Self> {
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

    pub(super) async fn resolve(
        self,
        pool: &PgPool,
    ) -> Result<Option<ChatProxySelection>, sqlx::Error> {
        let row: Option<(i32, Option<String>)> = sqlx::query_as(
            "SELECT m.id, to_jsonb(p)->>($3::text) FROM public.llm_profiles p
             JOIN public.llms m ON m.id=(to_jsonb(p)->>($2::text))::integer AND m.deleted_at IS NULL
             JOIN public.llm_providers c ON c.id=m.llm_provider_id AND c.deleted_at IS NULL
                AND (c.is_active OR c.catalog_code='openai-codex')
             WHERE p.code=$1 AND (m.primary_capability='chat' OR m.service_capabilities ? 'chat')",
        )
        .bind(self.code)
        .bind(self.field.model)
        .bind(self.field.effort)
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
pub(super) async fn resolve_chat_proxy_model(
    pool: &PgPool,
    selector: &str,
    exact_id: bool,
) -> Result<Option<ChatProxySelection>, sqlx::Error> {
    let mut tx = pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    let query = "SELECT m.id, (p.is_active OR p.catalog_code IS NOT DISTINCT FROM 'openai-codex') FROM public.llms m
         LEFT JOIN public.llm_providers p ON p.id=m.llm_provider_id AND p.deleted_at IS NULL
         WHERE m.deleted_at IS NULL AND ";
    let mut matched: Option<(i32, Option<bool>)> = if exact_id {
        None
    } else {
        sqlx::query_as(&format!("{query}m.code=$1"))
            .bind(selector)
            .fetch_optional(&mut *tx)
            .await?
    };
    let mut reasoning_effort = None;
    if !exact_id
        && matched.is_none()
        && let Some(field) = chat_proxy_tier(selector)
        && let Some(id) = current_profile_id(&mut tx).await?
        && let Some(profile) = read_profile(&mut tx, Some(id)).await?
        && let Some(id) = profile.model_id(field)
    {
        matched = sqlx::query_as(&format!("{query}m.id=$1"))
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
        if matched.is_some() {
            reasoning_effort = profile.reasoning_effort(field);
        }
    }
    if matched.is_none()
        && let Ok(id) = selector
            .strip_prefix("llm-")
            .unwrap_or(selector)
            .parse::<i32>()
        && id > 0
    {
        matched = sqlx::query_as(&format!("{query}m.id=$1"))
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(matched.map(|(id, provider_active)| ChatProxySelection {
        id,
        provider_active,
        reasoning_effort,
    }))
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
    Ok(
        sqlx::query_scalar::<_, Option<String>>("SELECT value FROM params WHERE name = $1")
            .bind(CURRENT_PROFILE_PARAM)
            .fetch_optional(connection)
            .await?
            .flatten()
            .and_then(|value| value.trim().parse::<i32>().ok()),
    )
}

#[derive(Default, sqlx::FromRow)]
struct AgentProfiles {
    profile_id: Option<i32>,
    fallback_profile_id: Option<i32>,
}

#[derive(sqlx::FromRow)]
struct Profile {
    id: i32,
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

pub(super) async fn process_tier(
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
    let Some(profile) = sqlx::query_as::<_, Profile>(
        "SELECT p.id,to_jsonb(p) AS fields FROM public.llm_profiles p WHERE id=$1 FOR SHARE",
    )
    .bind(id)
    .fetch_optional(db)
    .await?
    else {
        return Ok(None);
    };
    Ok(profile.model_id(field).map(|llm_id| FallbackModel {
        profile_id: id,
        llm_id,
        reasoning_effort: profile.reasoning_effort(field),
    }))
}

/// Read the Dream slot and its alternate from the same profile snapshot.
pub(super) async fn resolve_summary_model(
    pool: &PgPool,
    agent_id: Option<i32>,
    purpose: &str,
) -> Result<Option<(i32, StandaloneProfileSelection)>, sqlx::Error> {
    let mut transaction = pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    let model: Option<i32> = sqlx::query_scalar(
        "SELECT l.id FROM llm_profiles p
         JOIN llms l ON l.id=p.text_ultra_low_llm_id AND l.deleted_at IS NULL
         WHERE p.id = coalesce(
             (SELECT profile_id FROM agents WHERE id=$1 AND deleted_at IS NULL),
             (SELECT CASE WHEN pg_input_is_valid(btrim(value), 'integer')
                         THEN btrim(value)::integer END FROM params WHERE name=$2))
         AND ($1::integer IS NULL OR EXISTS(
             SELECT 1 FROM agents WHERE id=$1 AND deleted_at IS NULL))",
    )
    .bind(agent_id)
    .bind(CURRENT_PROFILE_PARAM)
    .fetch_optional(&mut *transaction)
    .await?;
    let Some(model) = model else {
        return Ok(None);
    };
    let selection = resolve(
        &mut transaction,
        agent_id,
        model,
        Some(ULTRA_LOW.model),
        purpose,
        true,
    )
    .await?;
    transaction.commit().await?;
    Ok(Some((model, selection)))
}

/// Distinguish an empty Goal Decision slot from an unavailable configured model.
/// The caller keeps this transaction open through its state transition.
pub(crate) async fn goal_decision_declared(
    db: &mut PgConnection,
    agent_id: i32,
) -> Result<bool, sqlx::Error> {
    Ok(goal_decision_model_id(db, agent_id).await?.is_some())
}

pub(super) async fn effective_goal_profile_id(
    db: &mut PgConnection,
    agent_id: i32,
    lock: bool,
) -> Result<Option<i32>, sqlx::Error> {
    let suffix = if lock { " FOR SHARE" } else { "" };
    let profile: Option<i32> = sqlx::query_scalar(&format!(
        "SELECT profile_id FROM public.agents WHERE id=$1 AND deleted_at IS NULL{suffix}",
    ))
    .bind(agent_id)
    .fetch_one(&mut *db)
    .await?;
    let profile = match profile {
        Some(profile) => profile,
        None => {
            let current: Option<Option<String>> = sqlx::query_scalar(&format!(
                "SELECT value FROM public.params WHERE name=$1{suffix}"
            ))
            .bind(CURRENT_PROFILE_PARAM)
            .fetch_optional(&mut *db)
            .await?;
            let Some(current) = current.flatten() else {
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

    let agent = match agent_id {
        None => AgentProfiles::default(),
        Some(agent_id) => {
            let Some(agent) = sqlx::query_as::<_, AgentProfiles>(
                "SELECT profile_id, fallback_profile_id FROM agents WHERE id = $1 AND deleted_at IS NULL",
            )
            .bind(agent_id)
            .fetch_optional(&mut *connection)
            .await? else {
                return Ok(result);
            };
            agent
        }
    };
    let primary_id = match agent.profile_id {
        Some(id) => Some(id),
        None => {
            // Read the persisted pointer for each admission, so profile switches
            // made by either backend apply to subsequent requests.
            current_profile_id(connection).await?
        }
    };
    let Some(primary_id) = primary_id else {
        return Ok(result);
    };
    let Some(primary) = read_profile(connection, Some(primary_id)).await? else {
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
        agent.fallback_profile_id,
        field,
    )
    .await?;
    Ok(result)
}

async fn read_profile(
    connection: &mut PgConnection,
    id: Option<i32>,
) -> Result<Option<Profile>, sqlx::Error> {
    sqlx::query_as(
        "SELECT p.id, to_jsonb(p) AS fields FROM llm_profiles p
         WHERE p.id = $1 OR ($1::integer IS NULL AND p.is_default_fallback)",
    )
    .bind(id)
    .fetch_optional(connection)
    .await
}

async fn resolve_fallback(
    connection: &mut PgConnection,
    primary_profile_id: i32,
    primary_llm_id: i32,
    fallback_profile_id: Option<i32>,
    field: ModelField,
) -> Result<Option<FallbackModel>, sqlx::Error> {
    let Some(profile) = read_profile(connection, fallback_profile_id)
        .await?
        .filter(|profile| profile.id != primary_profile_id)
    else {
        return Ok(None);
    };
    let Some(llm_id) = profile.model_id(field).filter(|&id| id != primary_llm_id) else {
        return Ok(None);
    };
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM llms WHERE id = $1 AND deleted_at IS NULL)",
    )
    .bind(llm_id)
    .fetch_one(connection)
    .await?;
    Ok(exists.then(|| FallbackModel {
        profile_id: profile.id,
        llm_id,
        reasoning_effort: profile.reasoning_effort(field),
    }))
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;

    #[tokio::test]
    #[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
    async fn postgres_standalone_profile_selection_freezes_only_the_exact_configured_alternate() {
        let database_url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
        let pool = PgPool::connect(&database_url).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT current_database()")
                .fetch_one(&pool)
                .await
                .unwrap(),
            "rust_test",
        );
        assert_eq!(
            resolve_standalone(&pool, Some(-1), 1, Some(LOW.model), "agent.exec", true)
                .await
                .unwrap(),
            StandaloneProfileSelection::default(),
        );
        let mut transaction = pool.begin().await.unwrap();
        let suffix = Uuid::new_v4().simple().to_string();
        let user: i32 = sqlx::query_scalar(
            "INSERT INTO users (email, hashed_password, is_active)
             VALUES ($1, 'synthetic', true) RETURNING id",
        )
        .bind(format!("profile-selection-{suffix}@example.invalid"))
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        let title: i32 = sqlx::query_scalar(
            "INSERT INTO titles (label, gender) VALUES ('Profile fixture', 'X') RETURNING id",
        )
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        let provider: i32 = sqlx::query_scalar(
            "INSERT INTO llm_providers (name, base_url)
             VALUES ($1, 'http://127.0.0.1:1/v1') RETURNING id",
        )
        .bind(format!("Profile fixture {suffix}"))
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        let models = sqlx::query_scalar::<_, i32>(
            "INSERT INTO llms (llm_provider_id, code, llm_name, label)
             VALUES ($1, $2, 'primary', 'Primary'), ($1, $3, 'shared', 'Shared'),
                    ($1, $4, 'explicit', 'Explicit') RETURNING id",
        )
        .bind(provider)
        .bind(format!("primary-{suffix}"))
        .bind(format!("shared-{suffix}"))
        .bind(format!("explicit-{suffix}"))
        .fetch_all(&mut *transaction)
        .await
        .unwrap();
        let [primary, shared, explicit]: [i32; 3] = models.try_into().unwrap();
        sqlx::query(
            "UPDATE llm_profiles SET is_default_fallback = false WHERE is_default_fallback",
        )
        .execute(&mut *transaction)
        .await
        .unwrap();
        let profiles = sqlx::query_scalar::<_, i32>(
            "INSERT INTO llm_profiles
                (code, label, created_at, updated_at, is_default_fallback,
                 text_low_llm_id, text_low_reasoning_effort, text_high_llm_id,
                 text_high_reasoning_effort, text_standard_reasoning_effort)
             VALUES ($1, 'Primary', now(), now(), false, $4, ' Medium ', $4, 'high', 'max'),
                    ($2, 'Shared', now(), now(), true, $5, 'minimal', $6, 'high', null),
                    ($3, 'Explicit', now(), now(), false, $6, 'max', null, null, null)
             RETURNING id",
        )
        .bind(format!("primary-{suffix}"))
        .bind(format!("shared-{suffix}"))
        .bind(format!("explicit-{suffix}"))
        .bind(primary)
        .bind(shared)
        .bind(explicit)
        .fetch_all(&mut *transaction)
        .await
        .unwrap();
        let [primary_profile, shared_profile, explicit_profile]: [i32; 3] =
            profiles.try_into().unwrap();
        let agents = sqlx::query_scalar::<_, i32>(
            "INSERT INTO agents (user_id, title_id, first_name, last_name, code, profile_id,
                                  fallback_profile_id)
             VALUES ($1, $2, 'Fixture', 'Shared fallback', $3, null, null),
                    ($1, $2, 'Fixture', 'Explicit fallback', $4, $5, $6) RETURNING id",
        )
        .bind(user)
        .bind(title)
        .bind(format!("shared-{suffix}"))
        .bind(format!("explicit-{suffix}"))
        .bind(primary_profile)
        .bind(explicit_profile)
        .fetch_all(&mut *transaction)
        .await
        .unwrap();
        let [inherited, owned]: [i32; 2] = agents.try_into().unwrap();
        sqlx::query(
            "INSERT INTO params (name, value) VALUES ($1, $2)
             ON CONFLICT (name) DO UPDATE SET value = EXCLUDED.value",
        )
        .bind(CURRENT_PROFILE_PARAM)
        .bind(format!(" {primary_profile} "))
        .execute(&mut *transaction)
        .await
        .unwrap();

        for (agent, field, purpose, enabled, effort, fallback) in [
            (
                Some(inherited),
                Some(LOW.model),
                "agent.exec",
                true,
                Some("medium"),
                Some((shared_profile, shared, "low")),
            ),
            (
                Some(owned),
                Some(LOW.model),
                "agent.exec",
                true,
                Some("medium"),
                Some((explicit_profile, explicit, "max")),
            ),
            (
                Some(inherited),
                None,
                "agent.planning",
                true,
                None,
                Some((shared_profile, explicit, "high")),
            ),
            (
                Some(inherited),
                None,
                "unknown",
                true,
                None,
                Some((shared_profile, shared, "low")),
            ),
            (
                Some(owned),
                Some(HIGH.model),
                "agent.planning",
                true,
                Some("high"),
                None,
            ),
            (
                Some(owned),
                Some(STANDARD.model),
                "agent.exec",
                true,
                Some("max"),
                None,
            ),
            (
                Some(inherited),
                Some(LOW.model),
                "lab.profile_comparison",
                true,
                Some("medium"),
                None,
            ),
            (
                Some(inherited),
                Some(LOW.model),
                "agent.exec",
                false,
                Some("medium"),
                None,
            ),
            (
                None,
                Some(LOW.model),
                "agent.exec",
                true,
                Some("medium"),
                None,
            ),
        ] {
            let selection = resolve(&mut transaction, agent, primary, field, purpose, enabled)
                .await
                .unwrap();
            assert_eq!(
                selection,
                StandaloneProfileSelection {
                    reasoning_effort: effort.map(str::to_owned),
                    fallback: fallback.map(|(profile_id, llm_id, effort)| FallbackModel {
                        profile_id,
                        llm_id,
                        reasoning_effort: Some(effort.to_owned()),
                    }),
                },
                "{field:?}, {purpose}, {agent:?}",
            );
        }

        sqlx::query("UPDATE params SET value = 'invalid' WHERE name = $1")
            .bind(CURRENT_PROFILE_PARAM)
            .execute(&mut *transaction)
            .await
            .unwrap();
        assert_eq!(
            resolve(
                &mut transaction,
                Some(inherited),
                primary,
                Some(LOW.model),
                "agent.exec",
                true
            )
            .await
            .unwrap(),
            StandaloneProfileSelection::default(),
        );
        let selection = resolve(
            &mut transaction,
            Some(owned),
            primary,
            Some(LOW.model),
            "agent.exec",
            true,
        )
        .await
        .unwrap();
        let frozen = selection.fallback.unwrap();
        sqlx::query("UPDATE llm_profiles SET text_low_llm_id = $1 WHERE id = $2")
            .bind(primary)
            .bind(explicit_profile)
            .execute(&mut *transaction)
            .await
            .unwrap();
        assert!(
            resolve(
                &mut transaction,
                Some(owned),
                primary,
                Some(LOW.model),
                "agent.exec",
                true
            )
            .await
            .unwrap()
            .fallback
            .is_none()
        );
        assert_eq!(
            (frozen.profile_id, frozen.llm_id),
            (explicit_profile, explicit)
        );
        transaction.rollback().await.unwrap();
    }
}
