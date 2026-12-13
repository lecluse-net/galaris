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
fn valid(s: &str, limit: usize) -> bool {
    !s.is_empty() && s.chars().count() <= limit
}

pub(in crate::app::work) fn inherited(value: &Value) -> Result<Value, LaunchError> {
    let scope = Inherited::deserialize(value).map_err(|_| LaunchError::Conflict)?;
    if scope.schema_version != schema()
        || scope.revision < 1
        || !(1..=100).contains(&scope.requirements.len())
        || scope.grants.len() > 1000
        || scope.requirements.iter().any(|r| {
            !valid(&r.key, 100)
                || !valid(&r.instruction, 100_000)
                || !valid(&r.source_reference, 2000)
        })
        || scope.grants.iter().any(|g| {
            !valid(&g.target, 2000)
                || !valid(&g.capability, 100)
                || !valid(&g.source_reference, 2000)
                || !valid(&g.requirement_key, 100)
        })
    {
        return Err(LaunchError::Conflict);
    }
    Ok(json!(scope))
}

#[test]
fn legacy_owner_survives_delegation_and_corrupt_scopes_fail_closed() {
    let root = Uuid::new_v4();
    let mut metadata = json!({"source_work_id":root,"delivery_owner_task_id":root,
        "requirements":[{"key":"demand","instruction":"Synthetic","source_reference":"sample://root"}]});
    let result = inherited(&metadata).unwrap();
    assert_eq!(result["delivery_owner_work_id"], json!(root));
    assert_eq!(result["revision"], 1);
    metadata["requirements"] = json!([]);
    assert!(matches!(inherited(&metadata), Err(LaunchError::Conflict)));
}
