//! Redacted values for authorized human inspection only.
//! Never expose grant evidence, provider-controlled call IDs or raw checkpoints.
use super::{ToolReceipt, Uuid, caps};
use crate::app::connection::capabilities::{self, State};
use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

pub(crate) const INLINE_SECRET: &str = r"(bearer[[:space:]]+)[a-z0-9._~+/=-]+|((?:api[_-]?key|access[_-]?token|refresh[_-]?token|token|password|secret)[[:space:]]*[:=][[:space:]]*)[^[:space:],;]+|(?:sk|ghp|gho|github_pat|xox[baprs])[-_][a-z0-9_-]{12,}|eyj[a-z0-9_-]{10,}\.[a-z0-9_-]{10,}\.[a-z0-9_-]{10,}";

static INLINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("(?i){INLINE_SECRET}")).unwrap());
static SENSITIVE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)authorization|cookie|credential|password|passwd|secret|private[_ -]?key|api[_ -]?key|token(?:$|[^[:alnum:]])|bearer|session[_ -]?key").unwrap()
});

pub(crate) fn text(value: &str) -> String {
    let Some(safe) = crate::core::editorial::redact_secrets(value) else {
        return "[redacted]".to_owned();
    };
    INLINE
        .replace_all(&safe, "${1}${2}[redacted]")
        .into_owned()
}

pub(crate) fn projected(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| {
                    let child = if SENSITIVE.is_match(key) {
                        json!("[redacted]")
                    } else {
                        projected(value)
                    };
                    (text(key), child)
                })
                .collect(),
        ),
        Value::Array(values) => Value::Array(
            values
                .iter()
                .map(projected)
                .collect(),
        ),
        Value::String(s) => {
            // An argument can itself contain a serialized request. Preserve its
            // string type while filtering credentials inside the nested object.
            if s.trim_start().starts_with(['{', '['])
                && let Ok(nested) = serde_json::from_str::<Value>(s)
            {
                return Value::String(text(&projected(&nested).to_string()));
            }
            Value::String(text(s))
        }
        value => value.clone(),
    }
}

pub(crate) async fn visible(
    db: &mut sqlx::PgConnection,
    agent: i32,
    run: Uuid,
    receipts: Vec<ToolReceipt>,
) -> Result<Vec<ToolReceipt>, sqlx::Error> {
    let selected: Vec<_> = receipts
        .into_iter()
        .filter(|r| {
            let b = &r.binding;
            b.agent == agent && b.run == run && b.name == r.call.tool_name
            && b.connection.is_some() && b.service.is_some()
            // These have their own live authorization or resource scope.
            && r.memory_query.is_none() && r.attachment.is_none()
            && b.contacts.is_none() && b.mail.is_none() && b.management.is_none()
        })
        .collect();
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    let bindings: Vec<_> = selected
        .iter()
        .map(|r| {
            (
                r.binding.connection.unwrap(),
                r.binding.service.unwrap(),
                r.call.tool_name.as_str(),
            )
        })
        .collect();
    let policies = capabilities::tool_account_policies(db, agent, &bindings).await?;
    Ok(selected
        .into_iter()
        .zip(policies)
        .filter_map(|(receipt, (code, policy))| {
            let code = code?;
            let tool = caps::for_configuration(&code, true)
                .find(|tool| tool.name == receipt.call.tool_name)?;
            let state = policy.unwrap_or(tool.capability().default);
            matches!(state, State::Enabled | State::Ask).then_some(receipt)
        })
        .collect())
}

pub(crate) fn output(content: Value) -> Value {
    // Native tools may put encoded JSON in a text result. Resolve it before
    // redaction so password fields cannot hide in serialized objects.
    if let Some(text) = content.as_str()
        && text.trim_start().starts_with(['{', '['])
        && let Ok(value) = serde_json::from_str(text)
    {
        return projected(&value);
    }
    projected(&content)
}

#[test]
fn inspection_preserves_tool_results_but_redacts_credentials_in_nested_and_encoded_data() {
    let source = json!({
        "action": "enumerate",
        "total_tokens": 15,
        "values": [{"apiKey": "synthetic-secret", "label": "alpha"}],
        "request": json!({"refresh_token": "must-be-hidden", "page": 3}).to_string(),
        "note": "token=hide-me Authorization: Bearer synthetic-placeholder",
        "raw": "-----BEGIN PRIVATE KEY-----"
    });
    let long_key = "label".repeat(41);
    let list =
        json!([{"outer":{"inner":{(long_key.clone()):"x".repeat(4001),"password":"sensitive"}}}]);
    let full = projected(&json!(vec![list; 51]));
    assert_eq!(full[50][0]["outer"]["inner"][&long_key], "x".repeat(4001));
    assert_eq!(full[50][0]["outer"]["inner"]["password"], "[redacted]");
    let inspected = output(json!(source.to_string()));
    assert_eq!(inspected["total_tokens"], 15);
    assert_eq!(inspected["values"][0]["label"], "alpha");
    assert_eq!(inspected["values"][0]["apiKey"], "[redacted]");
    let nested: Value = serde_json::from_str(inspected["request"].as_str().unwrap()).unwrap();
    assert_eq!(nested["refresh_token"], "[redacted]");
    assert_eq!(nested["page"], 3);
    assert_eq!(inspected["raw"], "[redacted]");
    for private in [
        "hide-me",
        "synthetic-placeholder",
        "must-be-hidden",
        "synthetic-secret",
    ] {
        assert!(!inspected.to_string().contains(private));
    }
}
