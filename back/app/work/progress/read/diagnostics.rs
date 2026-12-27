use super::*;
use crate::core::editorial::{redact_secrets, safe_text};

fn text(value: &Value) -> Option<String> {
    let value = value.as_str()?.trim();
    if value.is_empty() {
        return None;
    }
    redact_secrets(value)
}

/// Keep ordinary strings in place, including long tool and model names.
pub(super) fn redact(value: &mut Value) {
    if let Some(raw) = value.as_str()
        && !safe_text(raw)
    {
        *value = redact_secrets(raw).map_or(Value::Null, Value::String);
    }
}

/// Called only after locking the visible Work and resolving its activity.
pub(super) async fn append(
    db: &mut Tx<'_>,
    id: Uuid,
    payload: &mut Value,
) -> Result<(), InferenceError> {
    let mut data: Value = sqlx::query_scalar(include_str!("diagnostics.sql"))
        .bind(id)
        .fetch_one(&mut **db)
        .await
        .map_err(|_| InferenceError::Storage)?;
    let mut context = match data["metadata"].take() {
        Value::Object(fields) => fields,
        _ => Map::new(),
    };
    for field in context.values_mut() {
        redact(field);
    }
    for key in ["driver_code", "effort", "route"] {
        if let Some(value) = text(&data[key]) {
            context.entry(key).or_insert(Value::String(value));
        }
    }
    if let Some(success) = data["success"].as_bool() {
        context.insert("success".into(), json!(success));
        let mut tools = match data["tools_used"].take() {
            Value::Array(tools) => tools,
            _ => Vec::new(),
        };
        tools.retain_mut(|name| {
            redact(name);
            name.is_string()
        });
        context.insert("tools_used".into(), Value::Array(tools));
    }
    payload["execution_context"] = Value::Object(context);
    payload["last_error"] = text(&payload["last_error"]).into();
    for field in [
        "failure_code",
        "failure_reason",
        "failure_source",
        "latest_llm_call",
    ] {
        payload[field] = Value::Null;
    }
    let mut failure = data["failure"].take();
    if failure.is_null() {
        return Ok(());
    }
    let mut call = failure["call"].take();
    let attempt = &failure["attempt"];
    let reason = text(&attempt["error"]);
    if attempt["id"].is_string() && attempt["id"] == payload["latest_attempt"]["id"] {
        payload["latest_attempt"]["error"] = json!(reason);
        payload["latest_attempt"]["retryable"] = attempt["retryable"].clone();
    }
    let model_error = text(&call["error"]);
    if call.is_object() {
        for field in ["provider", "model", "finish_reason"] {
            redact(&mut call[field]);
        }
        call["error"] = json!(model_error);
        payload["latest_llm_call"] = call;
    }
    payload["failure_code"] =
        json!(text(&failure["code"]).or_else(|| text(&failure["contract_code"])));
    // A concrete deadline outranks earlier tool failures. Generic scheduler
    // wrappers are only useful when no more precise cause survived.
    let actionable = reason.as_deref().filter(|s| {
        !matches!(
            *s,
            "Attempt ended with an unsuccessful execution result."
                | "The action returned a failed result."
                | "L’action a renvoyé un résultat en échec."
        )
    });
    let message = &failure["message"];
    let selected = text(&failure["structured"]).map(|v| (v, "execution_metadata"))
        .or_else(|| text(&failure["contract"]).map(|v| (v, "execution_failure")))
        .or_else(|| actionable.map(|v| (v.to_owned(), "attempt")))
        .or_else(|| text(&message["content"]).map(|v| (v, "execution_message")))
        .or_else(|| model_error.map(|v| (v, "llm_call")))
        .or_else(|| reason.map(|v| (v, "attempt")))
        .or_else(|| payload["last_error"].as_str().map(|v| (v.to_owned(), "work")))
        .or_else(|| text(&failure["result"]).map(|v| (v, "execution_result")));
    if let Some((value, origin)) = selected {
        payload["failure_reason"] = Value::String(value);
        payload["failure_source"] = match origin {
            "execution_message" => text(&message["tool"])
                .map(|name| Value::String(format!("execution_tool:{name}")))
                .unwrap_or_else(|| origin.into()),
            _ => origin.into(),
        };
    }
    Ok(())
}
