//! The human launch request carries business input. The durable workflow,
//! service, and file bindings come only from the authorized server catalogue.
use std::collections::BTreeMap;

use axum::http::StatusCode;
use serde::{Deserialize, Deserializer, de::Error};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    app::process::capabilities::canonical_data,
    app::process::capabilities::external as adapter,
    core::http::{ApiError, query_flag},
};

#[derive(Deserialize)]
pub(in crate::app::process) struct FileInput {
    pub uri: String,
    #[serde(default)]
    pub description: String,
    pub slot: Option<String>,
}

#[derive(Deserialize)]
pub(in crate::app::process) struct Request {
    #[serde(deserialize_with = "agent")]
    pub agent_id: i32,
    pub workflow_id: String,
    #[serde(default = "empty_object", deserialize_with = "input")]
    pub input: Value,
    #[serde(default)]
    pub files: Vec<FileInput>,
    #[serde(default, deserialize_with = "wait")]
    pub wait_for_completion: bool,
    pub idempotency_key: Option<String>,
    pub start_event_id: Option<String>,
    pub actor_assignments: Option<BTreeMap<String, i32>>,
    pub work_id: Option<Uuid>,
    #[serde(default = "internal")]
    pub runtime: String,
}

fn empty_object() -> Value {
    Value::Object(Map::new())
}

fn internal() -> String {
    "internal".into()
}

fn input<'de, D: Deserializer<'de>>(data: D) -> Result<Value, D::Error> {
    Option::<Map<String, Value>>::deserialize(data)?
        .map(Value::Object)
        .ok_or_else(|| D::Error::custom("Expected a process input object"))
}

fn agent<'de, D: Deserializer<'de>>(data: D) -> Result<i32, D::Error> {
    let value = Value::deserialize(data)?;
    match &value {
        Value::String(s) => s.trim().parse::<i32>().ok(),
        Value::Number(n) => n.as_i64().and_then(|n| i32::try_from(n).ok()),
        _ => None,
    }
    .ok_or_else(|| D::Error::custom("Invalid agent id"))
}

fn wait<'de, D: Deserializer<'de>>(data: D) -> Result<bool, D::Error> {
    match Value::deserialize(data)? {
        Value::Bool(b) => Some(b),
        Value::Number(n) if n.as_i64() == Some(1) => Some(true),
        Value::Number(n) if n.as_i64() == Some(0) => Some(false),
        Value::String(s) => query_flag(Some(&s)).ok().flatten(),
        _ => None,
    }
    .ok_or_else(|| D::Error::custom("Invalid wait_for_completion flag"))
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

impl Request {
    pub(in crate::app::process) fn validate_external(&self) -> Result<(), ApiError> {
        if self.files.iter().any(|file| file.uri.is_empty()) {
            return Err(invalid("A resource URI is required"));
        }
        if self.start_event_id.is_some() {
            return Err(invalid(
                "Start Event selection requires a Galaris process",
            ));
        }
        if self
            .actor_assignments
            .as_ref()
            .is_some_and(|actors| !actors.is_empty())
        {
            return Err(invalid("Actor assignments require a Galaris process"));
        }
        Ok(())
    }

    pub(in crate::app::process) fn snapshot(&self, label: &str, files: &[Value]) -> Value {
        json!({
            "version": 1,
            "workflow_id": self.workflow_id,
            "process_label": label,
            "service_code": adapter::service_code(),
            "input": self.input,
            "files": files,
        })
    }

    pub(in crate::app::process) async fn fingerprint(
        &self,
        process_id: i32,
        files: &[Value],
    ) -> Result<String, ApiError> {
        // Match the Python deduplication window, including historical launches.
        // Generated ids, URLs, expiry and captions vary between two admissions.
        let stable = files
            .iter()
            .map(|file| {
                json!({
                    "uri": file["uri"], "runtime": file["runtime"], "size": file["size"],
                })
            })
            .collect::<Vec<_>>();
        let invocation = json!({"process_id":process_id, "input":self.input, "files":stable});
        let canonical = canonical_data(&invocation.to_string()).await
            .map_err(|_| invalid("Invalid process input"))?;
        Ok(hex::encode(Sha256::digest(canonical.as_bytes())))
    }
}

#[cfg(all(test, galaris_server))]
#[path = "../tests/external_admission/external_inputs/mod.rs"]
mod tests;
