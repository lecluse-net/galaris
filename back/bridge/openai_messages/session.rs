use serde_json::Value;
pub fn contains_token(value: &Value, token: &str) -> bool {
    match value {
        Value::String(s) => s.contains(token),
        Value::Array(values) => values.iter().any(|v| contains_token(v, token)),
        Value::Object(map) => map
            .iter()
            .any(|(key, value)| key.contains(token) || contains_token(value, token)),
        _ => false,
    }
}

pub struct DeepSession {
    pub id: uuid::Uuid,
    pub native: Option<String>,
    pub control: Option<(i32, String)>,
    pub inference: Option<String>,
}

pub struct WorkIdentity {
    pub run_scoped_llm: bool,
    pub agent: i32,
    pub work: uuid::Uuid,
    pub run: uuid::Uuid,
}
/// Only the wire limits and deadlines used by this transport.
#[derive(Clone, Debug, PartialEq)]
pub struct ExecutionPolicy {
    pub stream_close_timeout_seconds: f64,
    pub execution_timeout_seconds: Option<f64>,
    pub idle_timeout_seconds: Option<f64>,
    pub max_message_bytes: u64,
    pub max_result_bytes: u64,
    pub max_stream_bytes: u64,
}
