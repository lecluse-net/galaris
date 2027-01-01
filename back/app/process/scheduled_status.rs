//! The minimal read contract for processes launched by a scheduler.

use crate::app::process::persistence::scheduled_status as statements;
use std::collections::BTreeMap;

use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

#[derive(FromRow)]
pub struct Status {
    pub id: Uuid,
    pub engine: String,
    state: String,
}

impl Status {
    pub fn execution_state(&self) -> &'static str {
        match self.state.as_str() {
            "success" => "done",
            "cancelled" => "cancelled",
            "error" => "error",
            "running" => "running",
            "waiting" => "waiting",
            "paused" => "paused",
            "queued" => "queued",
            _ => "unavailable",
        }
    }
}

pub async fn inspect(
    db: &mut PgConnection,
    agent: i32,
    ids: &[Uuid],
) -> Result<BTreeMap<Uuid, Status>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows = sqlx::query_as::<_, Status>(
        statements::INSPECT_SELECT_RUNS,
    )
    .bind(ids)
    .bind(agent)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|row| (row.id, row)).collect())
}
