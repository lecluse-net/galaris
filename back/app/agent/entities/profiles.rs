//! Driver and model selections for admission. Retain the caller's locks and
//! keep personal instructions and model choices out of shared catalogues.
use serde_json::Value;
use sqlx::{FromRow, PgConnection, PgExecutor};

/// Reserve the agent for an effect, or share its current identity for a read.
pub(crate) async fn lock_by_code(
    db: &mut PgConnection,
    code: &str,
    reserve: bool,
) -> Result<Option<(i32, String)>, sqlx::Error> {
    sqlx::query_as(if reserve {
        "SELECT id,agent_driver FROM public.agents WHERE code=$1 AND deleted_at IS NULL FOR NO KEY UPDATE"
    } else {
        "SELECT id,agent_driver FROM public.agents WHERE code=$1 AND deleted_at IS NULL FOR SHARE"
    })
    .bind(code)
    .fetch_optional(db)
    .await
}

pub(crate) async fn driver<'e>(
    db: impl PgExecutor<'e>,
    id: i32,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT agent_driver FROM public.agents WHERE id=$1 AND deleted_at IS NULL")
        .bind(id)
        .fetch_optional(db)
        .await
}

pub(crate) async fn managed_driver(
    db: &mut PgConnection,
    id: i32,
    user: i32,
    global: bool,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT agent_driver FROM public.agents WHERE id=$1 AND deleted_at IS NULL
         AND (user_id=$2 OR $3)",
    )
    .bind(id)
    .bind(user)
    .bind(global)
    .fetch_optional(db)
    .await
}

pub(crate) async fn lock_driver(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT agent_driver FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

#[derive(FromRow)]
pub(crate) struct Identity {
    pub(crate) user_id: i32,
    pub(crate) authorization_version: i32,
    pub(crate) code: String,
    pub(crate) agent_driver: String,
}

/// Bind an operation to one locked generation of the managed identity.
pub(crate) async fn lock_managed_identity(
    db: &mut PgConnection,
    id: i32,
    user: i32,
    global: bool,
) -> Result<Option<Identity>, sqlx::Error> {
    sqlx::query_as(
        "SELECT user_id,authorization_version,code,agent_driver FROM public.agents
         WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3) FOR SHARE",
    )
    .bind(id)
    .bind(user)
    .bind(global)
    .fetch_optional(db)
    .await
}

pub(crate) async fn lock_managed_driver(
    db: &mut PgConnection,
    id: i32,
    user: i32,
    global: bool,
) -> Result<Option<String>, sqlx::Error> {
    Ok(lock_managed_identity(db, id, user, global)
        .await?
        .map(|row| row.agent_driver))
}

pub(crate) async fn lock_initial_console_agent(
    db: &mut PgConnection,
    id: i32,
    code: &str,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.agents WHERE id=$1 AND code=$2 AND deleted_at IS NULL
         AND agent_driver IN ('internal','claude_embedded') FOR SHARE",
    )
    .bind(id)
    .bind(code)
    .fetch_optional(db)
    .await?
    .is_some())
}

pub(crate) async fn lock_external_instructions(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT concat_ws(chr(10)||chr(10),nullif(left(personality,4096),''),
             nullif(left(job_description,4096),'')) FROM public.agents
         WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// The caller has already authorized the room and locked its participant.
pub(crate) async fn voice_profile<'e>(
    db: impl PgExecutor<'e>,
    id: i32,
) -> Result<(Option<String>, Option<i32>), sqlx::Error> {
    sqlx::query_as("SELECT voice,profile_id FROM public.agents WHERE id=$1")
        .bind(id)
        .fetch_one(db)
        .await
}

/// A removed model cannot remain the agent's speech or realtime voice.
pub(crate) async fn clear_model_voices(
    db: &mut PgConnection,
    ids: &[i32],
) -> Result<(), sqlx::Error> {
    if !ids.is_empty() {
        sqlx::query(
            "UPDATE public.agents SET voice=NULL WHERE deleted_at IS NULL AND EXISTS (
             SELECT FROM unnest($1::integer[]) selected(id)
             WHERE voice='tts:' || selected.id OR voice LIKE 'realtime:' || selected.id || ':%')",
        )
        .bind(ids)
        .execute(db)
        .await?;
    }
    Ok(())
}

pub(crate) async fn profile_in(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<Option<i32>>, sqlx::Error> {
    Ok(profiles_in(db, id).await?.map(|(profile, _)| profile))
}

pub(crate) async fn profiles_in(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<(Option<i32>, Option<i32>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT profile_id,fallback_profile_id FROM public.agents
         WHERE id=$1 AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// A present agent with no personal profile follows the current profile.
pub(crate) async fn lock_profile_in(
    db: &mut PgConnection,
    id: i32,
    owner: Option<i32>,
) -> Result<Option<Option<i32>>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT profile_id FROM public.agents WHERE id=$1 AND deleted_at IS NULL
         AND ($2::integer IS NULL OR user_id=$2) FOR SHARE",
    )
    .bind(id)
    .bind(owner)
    .fetch_optional(db)
    .await
}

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

#[derive(FromRow)]
pub(crate) struct ConversationProfile {
    pub(crate) profile_id: Option<i32>,
    pub(crate) first_name: String,
    pub(crate) last_name: String,
    pub(crate) job_title: Option<String>,
    pub(crate) personality: Option<String>,
    pub(crate) job_description: Option<String>,
}

/// Personal text is read only at admission, inside the owner's transaction.
pub(crate) async fn lock_conversation_profile(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<ConversationProfile>, sqlx::Error> {
    lock_work_profile(db, id, true).await
}

/// A worker without an external endpoint must still have an embedded driver
/// and no current or legacy endpoint assignment when admission takes the lock.
pub(crate) async fn lock_work_profile(
    db: &mut PgConnection,
    id: i32,
    external: bool,
) -> Result<Option<ConversationProfile>, sqlx::Error> {
    sqlx::query_as(
        "SELECT profile_id,first_name,last_name,job_title,left(personality,4096) AS personality,
                left(job_description,4096) AS job_description
         FROM public.agents a WHERE id=$1 AND deleted_at IS NULL
           AND ($2 OR (agent_driver IN ('internal','claude_embedded') AND work_harness_id IS NULL
             AND NOT EXISTS (SELECT FROM public.agent_harnesses h WHERE h.agent_id=a.id)))
         FOR SHARE OF a",
    )
    .bind(id)
    .bind(external)
    .fetch_optional(db)
    .await
}
