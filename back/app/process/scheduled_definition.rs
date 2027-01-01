//! Process-owned scheduler options. A scheduler must not add grants itself.

use crate::app::process::persistence::scheduled_definition as statements;
use serde::Serialize;
use sqlx::{FromRow, PgConnection};

#[derive(Serialize, FromRow)]
pub struct OptionView {
    pub id: i32,
    pub label: String,
    #[serde(skip)]
    pub code: Option<String>,
}

pub async fn options(
    db: &mut PgConnection,
    agent: i32,
    definition: Option<i32>,
) -> Result<Vec<OptionView>, sqlx::Error> {
    sqlx::query_as(
        statements::OPTIONS_SELECT_DEFINITIONS,
    ).bind(agent).bind(definition).fetch_all(db).await
}
