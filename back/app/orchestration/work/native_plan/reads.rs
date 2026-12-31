//! The planner sees only the names of available tools. Keep account
//! bindings in the private PLAN attempt and compare them again at each use.
use super::{InferenceError, PlanPublishError};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

type Reads = BTreeMap<String, Value>;

fn parse(snapshot: Option<&Value>) -> Result<Reads, InferenceError> {
    let Some(value) = snapshot else {
        return Ok(Reads::new());
    };
    let reads = Reads::deserialize(value).map_err(|_| InferenceError::Forbidden)?;
    Ok(reads)
}

pub(super) fn version(attempt: &Value) -> Result<Option<String>, PlanPublishError> {
    let catalogue = parse(attempt.get("native_plan_catalogue"))?;
    if catalogue.is_empty() {
        return Ok(None);
    }
    let bytes = serde_json::to_vec(&catalogue).map_err(|_| PlanPublishError::Conflict)?;
    Ok(Some(hex::encode(Sha256::digest(bytes))))
}

pub(in crate::app::orchestration::work::native_plan) fn names(
    attempt: &Value,
) -> Result<BTreeSet<String>, PlanPublishError> {
    Ok(parse(attempt.get("native_plan_catalogue"))?
        .into_keys()
        .collect())
}

pub(in crate::app::orchestration::work) fn select(
    snapshot: Option<&Value>,
    tools: &Value,
) -> Result<Reads, InferenceError> {
    let mut reads = parse(snapshot)?;
    Vec::<String>::deserialize(tools)
        .map_err(|_| InferenceError::Forbidden)?
        .into_iter()
        .map(|name| {
            let permit = reads.remove(&name).ok_or(InferenceError::Forbidden)?;
            Ok((name, permit))
        })
        .collect()
}
