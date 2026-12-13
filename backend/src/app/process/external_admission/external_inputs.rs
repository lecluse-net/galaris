//! The human launch request carries business input. The durable workflow,
//! service, and file bindings come only from the authorized server catalogue.
use std::collections::BTreeMap;

use axum::http::StatusCode;
use serde::{Deserialize, Deserializer, de::Error};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    app::document::canonical_data,
    bridge::n8n,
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
        if let Some(key) = &self.idempotency_key {
            if key.chars().count() > 255 {
                return Err(invalid("Invalid idempotency key"));
            }
            for (prefix, message) in [
                (
                    "bpmn-parallel-start:",
                    "This invocation identity is reserved for BPMN Parallel Multiple starts",
                ),
                (
                    "calendar-trigger:",
                    "This invocation identity is reserved for Calendar launches",
                ),
                (
                    "bpmn-message:",
                    "This invocation identity is reserved for BPMN Message deliveries",
                ),
                (
                    "bpmn-signal:",
                    "This invocation identity is reserved for BPMN Signal deliveries",
                ),
            ] {
                if key.trim().starts_with(prefix) {
                    return Err(invalid(message));
                }
            }
        }
        if self.start_event_id.is_some() {
            return Err(invalid(
                "Start Event selection requires a native BPMN process",
            ));
        }
        if self
            .actor_assignments
            .as_ref()
            .is_some_and(|actors| !actors.is_empty())
        {
            return Err(invalid("Actor assignments require a native BPMN process"));
        }
        Ok(())
    }

    pub(in crate::app::process) fn snapshot(&self, label: &str, files: &[Value]) -> Value {
        json!({
            "version": 1,
            "workflow_id": self.workflow_id,
            "process_label": label,
            "service_code": n8n::SERVICE_CODE,
            "input": self.input,
            "files": files,
        })
    }

    pub(in crate::app::process) fn fingerprint(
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
        let canonical = canonical_data(&invocation.to_string())
            .map_err(|_| invalid("Invalid process input"))?;
        Ok(hex::encode(Sha256::digest(canonical.as_bytes())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_launch_retains_business_input_and_uses_stable_file_identity() {
        let request: Request = serde_json::from_value(json!({
            "agent_id":"42", "workflow_id":"A-1", "wait_for_completion":"yes",
            "input":{"nested":{"z":"é","a":[true,null]}, "n":1e-7},
            "authorization_permit":"ignored", "service_code":"other",
            "files":[{"uri":"document://synthetic","download_url":"ignored"}]
        }))
        .unwrap();
        request.validate_external().unwrap();
        assert!(request.wait_for_completion);
        assert_eq!(request.runtime, "internal");
        let mut files = [
            json!({"uri":"document://synthetic","runtime":"internal","size":12,
                               "id":"a", "download_url":"https://example.invalid/a"}),
        ];
        let snapshot = request.snapshot("Synthetic", &files);
        assert_eq!(snapshot["input"], request.input);
        assert_eq!(snapshot["service_code"], "n8n");
        assert_eq!(snapshot["files"][0]["id"], "a");
        assert!(
            !snapshot
                .as_object()
                .unwrap()
                .contains_key("authorization_permit")
        );
        let hash = request.fingerprint(42, &files).unwrap();
        assert_eq!(
            hash,
            "6aae6e2c9a8a53e853d8181bb8df3d32fec076012c92f93593b19bf2bb749463"
        );
        files[0]["id"] = json!("b");
        files[0]["download_url"] = json!("https://example.invalid/b");
        assert_eq!(request.fingerprint(42, &files).unwrap(), hash);
        files[0]["size"] = json!(13);
        assert_ne!(request.fingerprint(42, &files).unwrap(), hash);
    }

    #[test]
    fn external_launch_rejects_reserved_identities_and_native_only_bindings() {
        let body = json!({"workflow_id":"flow", "agent_id":4});
        let parse = serde_json::from_value::<Request>;
        assert_eq!(parse(body.clone()).unwrap().input, json!({}));
        for mut field in [
            json!({"input":[]}),
            json!({"input":null}),
            json!({"files":[{"uri":""}]}),
            json!({"actor_assignments":{"reviewer":2}}),
            json!({"start_event_id":"entry"}),
            json!({"idempotency_key":"   calendar-trigger:77"}),
            json!({"idempotency_key":"bpmn-message:id"}),
            json!({"idempotency_key":"bpmn-signal:id"}),
            json!({"idempotency_key":"bpmn-parallel-start:id"}),
        ] {
            field
                .as_object_mut()
                .unwrap()
                .extend(body.as_object().unwrap().clone());
            assert!(!parse(field).is_ok_and(|r| r.validate_external().is_ok()));
        }
    }
}
