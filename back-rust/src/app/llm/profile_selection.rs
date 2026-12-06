use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{PgConnection, PgPool};

use crate::app::agent::contracts::InferenceRequest;

const CURRENT_PROFILE_PARAM: &str = "llm_profile_id";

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

fn preferred_usage(purpose: &str) -> Option<ModelField> {
    match purpose {
        "conversation.text" | "conversation.audio" | "agent.dispatch" => Some(LOW),
        "agent.exec" | "conversation.task_objective" | "process.exec" => Some(STANDARD),
        "agent.planning" | "agent.synthesis" | "agent.planning_recovery" => Some(HIGH),
        "goal.tracking" => Some(DECISION),
        purpose if purpose.starts_with("dream.") => Some(ULTRA_LOW),
        _ => None,
    }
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
        let value = self.fields[field.effort?]
            .as_str()?
            .trim()
            .to_ascii_lowercase();
        match value.as_str() {
            "minimal" => Some("low".to_owned()),
            "none" | "low" | "medium" | "high" | "xhigh" | "max" => Some(value),
            _ => None,
        }
    }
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
            sqlx::query_scalar::<_, Option<String>>("SELECT value FROM params WHERE name = $1")
                .bind(CURRENT_PROFILE_PARAM)
                .fetch_optional(&mut *connection)
                .await?
                .flatten()
                .and_then(|value| value.trim().parse::<i32>().ok())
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
