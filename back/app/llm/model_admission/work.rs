//! Locked routing choices for native Work. Dispatch freezes identifiers only.
//! Admission still validates the chosen live provider and model.
use sqlx::{FromRow, PgConnection};

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize, FromRow)]
pub(crate) struct DispatchTargets {
    pub(crate) profile: i32,
    pub(crate) decision: Option<i32>,
    pub(crate) low: Option<i32>,
    pub(crate) standard: Option<i32>,
    pub(crate) high: Option<i32>,
    pub(crate) high_effort: Option<String>,
}

pub(crate) async fn dispatch_targets(
    db: &mut PgConnection,
    profile: i32,
) -> Result<Option<DispatchTargets>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id AS profile,decision_llm_id AS decision,text_low_llm_id AS low,
           text_standard_llm_id AS standard,
           (SELECT m.id FROM public.llms m WHERE m.id=p.text_high_llm_id AND m.deleted_at IS NULL
            FOR SHARE) AS high, text_high_reasoning_effort AS high_effort
         FROM public.llm_profiles p WHERE id=$1 FOR SHARE",
    )
    .bind(profile)
    .fetch_optional(db)
    .await
}

#[derive(FromRow)]
pub(crate) struct Model {
    pub(crate) id: i32,
    pub(crate) code: String,
    pub(crate) name: String,
    pub(crate) reasoning_effort: Option<String>,
    pub(crate) executor_high: bool,
    pub(crate) provider_type: String,
    pub(crate) catalog_code: Option<String>,
    pub(crate) base_url: String,
    pub(crate) has_key: bool,
    pub(crate) encrypted_key: bool,
}

/// A denied high provider never causes a fallback to standard.
pub(crate) async fn load_model(
    db: &mut PgConnection,
    profile: i32,
    requester: i32,
    tier: &str,
) -> Result<Option<Model>, sqlx::Error> {
    if !matches!(tier, "dispatch" | "planner" | "executor_high" | "standard") {
        return Ok(None);
    }
    sqlx::query_as(
        "SELECT m.id, m.code, m.llm_name AS name,
                CASE WHEN $3::text='dispatch' THEN profile.text_low_reasoning_effort
                    WHEN $3::text='planner' OR selected.executor_high THEN profile.text_high_reasoning_effort
                    ELSE profile.text_standard_reasoning_effort END AS reasoning_effort,
                selected.executor_high,
                p.provider_type, p.catalog_code, p.base_url, NULLIF(p.api_key, '') IS NOT NULL AS has_key,
                COALESCE(left(p.api_key, 5) = 'gAAAA', false) AS encrypted_key
         FROM public.llm_profiles profile
         CROSS JOIN LATERAL (
             SELECT $3::text='executor_high' AND EXISTS (
                 SELECT FROM public.llms configured
                 WHERE configured.id=profile.text_high_llm_id AND configured.deleted_at IS NULL
             ) AS executor_high
         ) selected
         JOIN public.llms m ON m.id = CASE WHEN $3::text='dispatch' THEN profile.text_low_llm_id
            WHEN $3::text='planner' OR selected.executor_high THEN profile.text_high_llm_id
            ELSE profile.text_standard_llm_id END
         JOIN public.llm_providers p ON p.id = m.llm_provider_id
         WHERE profile.id = $1 AND ($3::text <> 'dispatch' OR profile.decision_llm_id IS NULL)
           AND m.deleted_at IS NULL AND NOT m.is_subscription
           AND m.resource_type = 'model' AND m.input_text AND m.output_text
           AND (m.primary_capability = 'chat' OR m.service_capabilities ? 'chat')
           AND p.deleted_at IS NULL AND p.is_active AND NULLIF(p.oauth_credentials, '') IS NULL
           AND (p.user_id IS NULL OR p.user_id = $2)
         FOR SHARE OF profile, m, p",
    )
    .bind(profile)
    .bind(requester)
    .bind(tier)
    .fetch_optional(db)
    .await
}
