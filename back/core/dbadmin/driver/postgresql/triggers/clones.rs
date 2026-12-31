use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json};

use super::{DbAdminError, ident, qualified};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in super::super::super::super) struct TriggerIdentity {
    pub schema: String,
    pub table: String,
    pub name: String,
}

impl TriggerIdentity {
    pub(in super::super::super::super) fn key(&self) -> String {
        format!(
            "{}.{}",
            qualified(&self.schema, &self.table),
            ident(&self.name)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in super::super::super::super) struct CloneMetadata {
    pub root: TriggerIdentity,
    pub trigger: TriggerIdentity,
    pub mode: String,
    pub comment: Option<String>,
}

pub(in super::super::super::super) async fn inspect_clones(
    connection: &mut PgConnection,
    schemas: &[String],
) -> Result<Vec<CloneMetadata>, DbAdminError> {
    let rows: Vec<Json<CloneMetadata>> = sqlx::query_scalar(include_str!("clones.sql"))
        .bind(schemas)
        .fetch_all(connection)
        .await?;
    Ok(rows.into_iter().map(|Json(clone)| clone).collect())
}
