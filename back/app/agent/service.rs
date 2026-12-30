//! Shared agent identity and configuration. Authorization, personal prompts
//! and binary avatars remain with their transaction or dedicated reader.
use crate::core::store::Snapshot;
use sqlx::PgPool;
use std::{collections::HashMap, sync::Arc};
use uuid::Uuid;

#[derive(sqlx::FromRow)]
pub(crate) struct Agent {
    pub id: i32,
    pub code: String,
    pub user_id: i32,
    pub title_id: i32,
    pub first_name: String,
    pub last_name: String,
    pub job_title: Option<String>,
    pub agent_driver: String,
    pub profile_id: Option<i32>,
    pub fallback_profile_id: Option<i32>,
    pub work_harness_id: Option<Uuid>,
    pub voice: Option<String>,
}

static AGENTS: Snapshot<HashMap<i32, Arc<Agent>>> = Snapshot::new(
    &["agents", "llm_profiles", "llms", "harnesses"],
);

pub(crate) async fn get(pool: &PgPool, agent_id: i32) -> Result<Option<Arc<Agent>>, sqlx::Error> {
    let agents = AGENTS.get(pool, || async {
        let rows = sqlx::query_as::<_, Agent>(
            "SELECT id,code,user_id,title_id,first_name,last_name,job_title,agent_driver,
                    profile_id,fallback_profile_id,work_harness_id,voice
             FROM public.agents WHERE deleted_at IS NULL",
        ).fetch_all(pool).await?;
        Ok::<_, sqlx::Error>(rows.into_iter().map(|row| (row.id, Arc::new(row))).collect())
    }).await?;
    Ok(agents.get(&agent_id).cloned())
}

#[cfg(test)]
#[path = "tests/service/mod.rs"]
mod tests;
