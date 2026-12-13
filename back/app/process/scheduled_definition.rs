//! Process-owned scheduler options. A scheduler must not add grants itself.

use serde::Serialize;
use sqlx::{FromRow, PgConnection};

#[derive(Serialize, FromRow)]
pub(crate) struct OptionView {
    pub(crate) id: i32,
    pub(crate) label: String,
    #[serde(skip)]
    pub(crate) code: Option<String>,
}

pub(crate) async fn options(
    db: &mut PgConnection,
    agent: i32,
    definition: Option<i32>,
) -> Result<Vec<OptionView>, sqlx::Error> {
    sqlx::query_as(
        "SELECT d.id,d.label,d.code FROM public.process_definitions d
         WHERE d.deleted_at IS NULL AND NOT d.archived AND ($2::integer IS NULL OR d.id=$2)
           AND NOT starts_with(d.engine_process_id,'agent_admin:')
           AND NOT starts_with(d.engine_process_id,'service_admin:')
           AND ((d.code IS NULL AND d.agent_id=$1) OR (
               d.code IS NOT NULL AND EXISTS(
                   SELECT FROM public.share_effective_access e
                   WHERE e.share_id=d.share_id AND e.agent_id=$1
               )
           ))
         ORDER BY d.label,d.id",
    ).bind(agent).bind(definition).fetch_all(db).await
}
