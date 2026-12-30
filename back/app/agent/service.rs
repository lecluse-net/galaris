//! Shared driver lookup for active agent records. Authorization remains separate.
use crate::core::store::Snapshot;
use sqlx::PgPool;
use std::{collections::HashMap, sync::Arc};

#[derive(sqlx::FromRow)]
pub(crate) struct Agent {
    pub id: i32,
    pub agent_driver: String,
}

static AGENTS: Snapshot<HashMap<i32, Arc<Agent>>> = Snapshot::new(
    &["agents", "llm_profiles", "llms", "harnesses"],
);

pub(crate) async fn get(pool: &PgPool, agent_id: i32) -> Result<Option<Arc<Agent>>, sqlx::Error> {
    let agents = AGENTS.get(pool, || async {
        let rows = sqlx::query_as::<_, Agent>(
            "SELECT id, agent_driver FROM public.agents WHERE deleted_at IS NULL",
        ).fetch_all(pool).await?;
        Ok::<_, sqlx::Error>(rows.into_iter().map(|row| (row.id, Arc::new(row))).collect())
    }).await?;
    Ok(agents.get(&agent_id).cloned())
}

#[cfg(test)]
#[path = "tests/service/mod.rs"]
mod tests;
