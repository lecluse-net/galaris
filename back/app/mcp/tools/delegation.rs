use super::*;
use crate::app::{
    inference::store::InferenceStore,
    mcp::execution_port::work::{LaunchError, native_text::delegation},
};
use sqlx::Acquire;
use uuid::Uuid;

pub(in crate::app::mcp) fn definition() -> Value {
    json!({"name":caps::WORK_RUN.name,"title":"Delegate Work",
        "description":"Delegate a self-contained text objective to another authorized internal agent. Returns a galaris://work/ URI. Use the same operation_id on retries.",
        "inputSchema":{"type":"object","additionalProperties":false,"required":["agent_id","label","objective"],
            "properties":{"agent_id":{"type":"integer"},"label":{"type":"string"},"objective":{"type":"string"},
            "mode":{"enum":["auto","exec"]},"effort":{"enum":["auto","standard","high"]},"disposition":{"const":"CREATE_NEW"},
            "document_access":{"enum":["read","write"]}}}})
}

pub(super) async fn call(
    pool: &sqlx::PgPool,
    tx: &mut Transaction<'_, Postgres>,
    principal: &Principal,
    params: &Value,
    key: Option<&Encryption>,
) -> Result<Value, ApiError> {
    let (true, Some(task), Some(key)) = (principal.managed, principal.task, key) else {
        return Ok(tool_error(NOT_AVAILABLE));
    };
    let op = if let Some(meta) = params["_meta"].get("galaris.execution/v1") {
        let Some(id) = meta["operation_id"]
            .as_str()
            .and_then(|v| Uuid::parse_str(v).ok())
            .filter(|v| !v.is_nil())
        else {
            return Ok(tool_error("Invalid operation_id"));
        };
        Some(id)
    } else {
        None
    };
    let schema = &definition()["inputSchema"];
    let Some(arguments) = call_arguments(params, schema).filter(|args| !unknown_fields(schema, args)) else {
        return Ok(invalid_call(schema, params));
    };
    // An MCP refusal is an HTTP success. Roll back even if admission
    // failed after inserting the child or reserving its inference.
    let mut savepoint = tx.begin().await?;
    match delegation::run(
        &mut savepoint,
        &InferenceStore::new(pool.clone()),
        key,
        principal.agent_id,
        task,
        Value::Object(arguments),
        op,
        None,
    )
    .await
    {
        Ok(id) => {
            savepoint.commit().await?;
            Ok(wrap_result(
                json!(format!("galaris://work/{id}")),
                false,
                None,
            ))
        }
        Err(error) => {
            savepoint.rollback().await?;
            match error {
                LaunchError::InvalidInput => Ok(invalid_call(schema, params)),
                LaunchError::Storage(e) => Err(e.into()),
                LaunchError::Inference(InferenceError::Storage) => Err(ApiError::internal()),
                LaunchError::Inference(InferenceError::MissingModel(setting)) => {
                    Ok(tool_error(setting.message("en")))
                }
                LaunchError::Conflict => Ok(tool_error("Operation conflict or no free Work slot.")),
                _ => Ok(tool_error(NOT_AVAILABLE)),
            }
        }
    }
}
