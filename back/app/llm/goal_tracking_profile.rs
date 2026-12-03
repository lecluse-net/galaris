//! Read whether the current instance profile supplies a live decision model.

use galaris_database::{Error, PgConnection, query_scalar};

use crate::dbadmin::{CURRENT_PARAM, parse_profile_id};

/// Match Goal's existing configuration hint, not a provider availability test.
/// No credential, provider request or other model usage is resolved here.
pub async fn configured(db: &mut PgConnection) -> Result<bool, Error> {
    let value: Option<Option<String>> =
        query_scalar("SELECT value FROM public.params WHERE name=$1")
            .bind(CURRENT_PARAM)
            .fetch_optional(&mut *db)
            .await?;
    let Some(profile) = value.flatten().as_deref().and_then(parse_profile_id) else {
        return Ok(false);
    };
    query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.llm_profiles profile
           JOIN public.llms llm ON llm.id=profile.decision_llm_id AND llm.deleted_at IS NULL
          WHERE profile.id=$1 AND (llm.primary_capability='decision' OR llm.service_capabilities ? 'decision'))",
    ).bind(profile).fetch_one(db).await
}
