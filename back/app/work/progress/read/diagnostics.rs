use super::*;
use crate::core::editorial::redact_secrets;

fn text(value: &Value) -> Option<String> {
    let value = value.as_str()?.trim();
    if value.is_empty() {
        return None;
    }
    redact_secrets(value).map(|s| s.chars().take(1000).collect())
}

/// Called only after locking the visible Work and resolving its activity.
pub(super) async fn append(
    db: &mut Tx<'_>,
    id: Uuid,
    payload: &mut Value,
) -> Result<(), InferenceError> {
    let data: Value = sqlx::query_scalar(include_str!("diagnostics.sql"))
        .bind(id)
        .fetch_one(&mut **db)
        .await
        .map_err(|_| InferenceError::Storage)?;
    let mut context = data["metadata"].as_object().cloned().unwrap_or_default();
    for key in ["driver_code", "effort", "route"] {
        if let Some(value) = text(&data[key]) {
            context.entry(key).or_insert(json!(value));
        }
    }
    if let Some(success) = data["success"].as_bool() {
        context.insert("success".into(), json!(success));
        context.insert(
            "tools_used".into(),
            data["tools_used"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into(),
        );
    }
    payload["execution_context"] = Value::Object(context);
    payload["last_error"] = json!(text(&payload["last_error"]));
    for field in [
        "failure_code",
        "failure_reason",
        "failure_source",
        "latest_llm_call",
    ] {
        payload[field] = Value::Null;
    }
    let failure = &data["failure"];
    if failure.is_null() {
        return Ok(());
    }
    let attempt = &failure["attempt"];
    let reason = text(&attempt["error"]);
    if attempt["id"].is_string() && attempt["id"] == payload["latest_attempt"]["id"] {
        payload["latest_attempt"]["error"] = json!(reason);
        payload["latest_attempt"]["retryable"] = attempt["retryable"].clone();
    }
    let mut call = failure["call"].clone();
    let model_error = text(&call["error"]);
    if call.is_object() {
        call["error"] = json!(model_error);
        payload["latest_llm_call"] = call;
    }
    payload["failure_code"] =
        json!(text(&failure["code"]).or_else(|| text(&failure["contract_code"])));
    // A concrete deadline outranks earlier tool failures. Generic scheduler
    // wrappers are only useful when no more precise cause survived.
    let actionable = reason.clone().filter(|s| {
        !matches!(
            s.as_str(),
            "Attempt ended with an unsuccessful execution result."
                | "The action returned a failed result."
                | "L’action a renvoyé un résultat en échec."
        )
    });
    let message = &failure["message"];
    let source = text(&message["tool"]).map(|name| format!("execution_tool:{name}"));
    for (candidate, origin) in [
        (text(&failure["structured"]), "execution_metadata"),
        (text(&failure["contract"]), "execution_failure"),
        (actionable, "attempt"),
        (
            text(&message["content"]),
            source.as_deref().unwrap_or("execution_message"),
        ),
        (model_error, "llm_call"),
        (reason, "attempt"),
        (text(&payload["last_error"]), "work"),
        (text(&failure["result"]), "execution_result"),
    ] {
        if let Some(value) = candidate {
            payload["failure_reason"] = json!(value);
            payload["failure_source"] = json!(origin);
            break;
        }
    }
    Ok(())
}
