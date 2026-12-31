//! An invalid inherited scope must not silently become an unscoped child.
use super::LaunchError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Inherited {
    #[serde(default = "schema")]
    schema_version: String,
    #[serde(default = "initial")]
    revision: i64,
    source_work_id: Uuid,
    #[serde(alias = "delivery_owner_task_id")]
    delivery_owner_work_id: Uuid,
    requirements: Vec<Requirement>,
    #[serde(default)]
    grants: Vec<Grant>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Requirement {
    key: String,
    instruction: String,
    source_reference: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    target: String,
    #[serde(default = "all")]
    capability: String,
    requirement_key: String,
    source_reference: String,
}

fn schema() -> String {
    "galaris.execution-scope/v1".into()
}
fn initial() -> i64 {
    1
}
fn all() -> String {
    "*".into()
}
fn valid(s: &str) -> bool {
    !s.is_empty() && !s.contains('\0')
}

pub(in crate::app::orchestration::work) fn inherited(value: &Value) -> Result<Value, LaunchError> {
    let scope = Inherited::deserialize(value).map_err(|_| LaunchError::Conflict)?;
    if scope.schema_version != schema()
        || scope.revision < 1
        || scope.requirements.is_empty()
        || scope.requirements.iter().any(|r| {
            !valid(&r.key)
                || !valid(&r.instruction)
                || !valid(&r.source_reference)
        })
        || scope.grants.iter().any(|g| {
            !valid(&g.target)
                || !valid(&g.capability)
                || !valid(&g.source_reference)
                || !valid(&g.requirement_key)
        })
    {
        return Err(LaunchError::Conflict);
    }
    Ok(json!(scope))
}

#[cfg(test)]
include!("../../tests/work/native_create/scope/cases.rs");
