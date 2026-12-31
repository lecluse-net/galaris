//! A generation Work may create only the single package named by its grant.
//! The Skill domain stages the directory. The caller commits its guard
//! together with the actual checkpoint, never at the nested savepoint.
use super::*;
use crate::app::skill::{change::files::Pending, files};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Creation {
    path: String,
    content: String,
    encoding: Option<String>,
}

const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid Service SKILL.md");
pub(crate) const EXISTS: &str = "The target already exists. Its content was preserved.";

fn bytes(target: &str, args: Value) -> Result<Vec<u8>, InferenceError> {
    let request: Creation = serde_json::from_value(args).map_err(|_| INVALID)?;
    if request.path != target {
        return Err(InferenceError::Forbidden);
    }
    let payload = match request.encoding.as_deref() {
        None | Some("utf-8") => request.content,
        Some("base64") => String::from_utf8(STANDARD.decode(request.content).map_err(|_| INVALID)?)
            .map_err(|_| INVALID)?,
        _ => return Err(INVALID),
    };
    if payload.contains("[content omitted after execution:") || payload.contains('\0') {
        return Err(INVALID);
    }
    Ok(payload.into_bytes())
}

pub(crate) async fn validate(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    work: Uuid,
    args: &Value,
) -> Result<i32, InferenceError> {
    let path = crate::app::orchestration::work::skill_admission::authorized(tx, agent, work)
        .await?
        .ok_or(InferenceError::Forbidden)?;
    let content = bytes(&path, args.clone())?;
    files::validate_service_skill(&path, &content)?;
    files::authorize_service_skill(tx, agent).await
}

pub(crate) async fn stage(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    work: Uuid,
    operation: Uuid,
    path: &str,
    args: &Value,
) -> Result<Option<(Value, Pending)>, InferenceError> {
    if crate::app::orchestration::work::skill_admission::authorized(tx, agent, work)
        .await?
        .as_deref()
        != Some(path)
    {
        return Err(InferenceError::Forbidden);
    }
    let content = bytes(path, args.clone())?;
    let (receipt, pending) = files::stage_service_skill(tx, agent, path, &content).await?;
    let Some(pending) = pending else {
        return Ok(None);
    };
    let title = path
        .strip_prefix("galaris://skill/")
        .and_then(|v| v.strip_suffix("/SKILL.md"))
        .ok_or(InferenceError::Storage)?;
    record_file(tx, work, operation, path, title, "file_create", 1).await?;
    Ok(Some((Value::String(receipt.to_string()), pending)))
}

pub(crate) async fn verify(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    args: &Value,
    path: &str,
    result: &Value,
) -> Result<(), InferenceError> {
    let content = bytes(path, args.clone())?;
    let receipt: Value = serde_json::from_str(result.as_str().ok_or(InferenceError::Forbidden)?)
        .map_err(|_| InferenceError::Forbidden)?;
    files::verify_service_skill(tx, agent, path, &content, &receipt).await
}

#[cfg(test)]
include!("../../../tests/work/inference/tool_effects/service_skill/cases.rs");
