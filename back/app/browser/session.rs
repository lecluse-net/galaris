//! Work-scoped sessions. The executor checks the same owner on every operation.
//! Only private file references and authorized observations enter the journal.
use super::{render::settings_in, render_browser};
use crate::app::{
    connection::runtime, harness::contracts::InferenceError,
    services::native_capabilities::browser,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use std::{collections::BTreeMap, sync::{LazyLock, OnceLock}};
use uuid::Uuid;

mod owners;

pub(crate) async fn executor_configured() -> bool {
    super::render::browser_token().await.is_ok()
}

const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid browser arguments.");
const BAD: InferenceError = InferenceError::Protocol("Invalid browser response.");
const STORAGE: InferenceError = InferenceError::Storage;
type Tx<'a> = Transaction<'a, Postgres>;

struct Input {
    schema: Value,
    validator: jsonschema::Validator,
}

/// Only built-in tools allocate a slot. Compile their canonical schema once,
/// never a schema received from a client or another tool.
fn validate(name: &str, schema: &Value, arguments: &Value) -> Result<(), InferenceError> {
    static INPUTS: LazyLock<BTreeMap<&str, OnceLock<Option<Input>>>> = LazyLock::new(|| {
        browser::TOOLS.iter().map(|tool| (tool.name, OnceLock::new())).collect()
    });
    let input = INPUTS.get(name).ok_or(INVALID)?
        .get_or_init(|| {
            let schema = browser::schema(name);
            let validator = jsonschema::validator_for(&schema).ok()?;
            Some(Input { schema, validator })
        })
        .as_ref()
        .ok_or(STORAGE)?;
    if input.schema != *schema || !input.validator.is_valid(arguments) {
        return Err(INVALID);
    }
    Ok(())
}

pub(crate) struct ApprovalSession {
    owner: (Uuid, Uuid, i32, i32),
    id: Uuid,
    ttl: u64,
    inspect: Value,
}

impl ApprovalSession {
    pub(crate) fn interval(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.ttl) / 2
    }

    pub(crate) async fn refresh(&self, pool: &PgPool) -> Result<bool, InferenceError> {
        if crate::app::work::active_browser_owners(pool, &[self.owner])
            .await.map_err(|_| STORAGE)?.is_empty()
        {
            return Ok(false);
        }
        let raw = render_browser("action", self.inspect.clone(), usize::MAX)
            .await.map_err(|_| BAD)?;
        let snapshot: Value = serde_json::from_slice(&raw).map_err(|_| BAD)?;
        if snapshot["session_id"] != self.inspect["session_id"] {
            return Err(BAD);
        }
        owners::track(pool, self.owner, self.id, self.ttl);
        Ok(true)
    }
}

pub(crate) struct Plan {
    agent: i32,
    work: Uuid,
    run: Uuid,
    connection: i32,
    expected: Option<[u8; 32]>,
    operation: &'static str,
    body: Value,
}

impl Plan {
    pub(crate) async fn prepare(
        tx: &mut Tx<'_>,
        agent: i32,
        work: Uuid,
        run: Uuid,
        connection: i32,
        name: &str,
        schema: &Value,
        mut body: Value,
    ) -> Result<Box<Self>, InferenceError> {
        validate(name, schema, &body)?;
        let action = name.strip_prefix("browser_").ok_or(INVALID)?;
        let operation = match action {
            "open" => "open",
            "close" => "close",
            _ => {
                body["action"] = json!(action);
                "action"
            }
        };
        if operation != "open" {
            let session = body["session_id"].as_str().ok_or(INVALID)?;
            if Uuid::parse_str(session).is_err() {
                return Err(INVALID);
            }
        }
        if let Some(raw) = body["url"].as_str() {
            let url = url::Url::parse(raw).map_err(|_| INVALID)?;
            if !matches!(url.scheme(), "http" | "https")
                || !url.username().is_empty()
                || url.password().is_some()
                || url.host_str().is_none()
            {
                return Err(INVALID);
            }
        }
        let output = match action {
            "content" | "screenshot" => action,
            _ => body["output"].as_str().unwrap_or("default"),
        };
        if operation != "close" {
            let screenshot = if output == "default" {
                let values = runtime::values_for_active_account(
                    tx, connection, agent, "browser", false, None,
                )
                .await
                .map_err(|_| STORAGE)?
                .ok_or(InferenceError::Forbidden)?;
                values
                    .effective_value("default_output", None)
                    .map_err(|_| InferenceError::Forbidden)?
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case("screenshot"))
            } else {
                output == "screenshot"
            };
            body["output"] = json!(if screenshot { "screenshot" } else { "content" });
            if screenshot && body["image_format"].is_null() {
                body["image_format"] = json!("jpeg");
            }
        }
        body["owner"] = json!({"agent_id":agent,"work_id":format!("{work}:{run}:{connection}")});
        body["settings"] = settings_in(tx).await.map_err(|_| STORAGE)?;
        Ok(Box::new(Self {
            agent,
            work,
            run,
            connection,
            operation,
            expected: None,
            body,
        }))
    }

    pub(crate) fn signature(&self) -> Value {
        // Presentation preferences can change while the browser works.
        // Keep the owner, operation, authorized target and approval proof.
        let mut target = self.body.clone();
        if let Some(fields) = target.as_object_mut() {
            for field in ["settings", "output", "image_format"] {
                fields.remove(field);
            }
        }
        json!({"body": target, "expected": self.expected})
    }

    pub(crate) fn require_observation(&mut self, digest: [u8; 32]) {
        self.expected = Some(digest);
    }

    /// Keep only the session identity and settings while the reviewer decides.
    /// No page target, input or navigation is executed by an idle refresh.
    pub(crate) fn approval_session(&self) -> Option<ApprovalSession> {
        Some(ApprovalSession {
            owner: (self.work, self.run, self.connection, self.agent),
            id: Uuid::parse_str(self.body["session_id"].as_str()?).ok()?,
            ttl: self.body["settings"]["session_ttl_seconds"].as_u64()?,
            inspect: json!({"action":"inspect", "owner":self.body["owner"],
                "session_id":self.body["session_id"], "settings":self.body["settings"]}),
        })
    }

    pub(crate) fn missing_session(&self) -> Value {
        json!({"session_id": self.body["session_id"], "error": "session_not_found"})
    }

    /// Only an explicit session_not_found response means there is no page
    /// to approve. Transport and protocol errors cannot prove this.
    pub(crate) async fn observe(&self) -> Result<Option<Value>, InferenceError> {
        let body = json!({
            "action":"inspect", "owner":self.body["owner"], "session_id":self.body["session_id"],
            "ref":self.body["ref"], "settings":self.body["settings"]
        });
        use super::render::Reply;
        match super::render::request("action", body, usize::MAX).await.map_err(|_| BAD)? {
            Reply::Data(raw) => self.observation(&raw).map(Some),
            Reply::Refused("session_not_found") => Ok(None),
            Reply::Refused(_) => Err(BAD),
            Reply::Failure(message) => Err(InferenceError::Unavailable(message)),
        }
    }

    fn observation(&self, raw: &[u8]) -> Result<Value, InferenceError> {
        let value: Value = serde_json::from_slice(raw).map_err(|_| BAD)?;
        let mut settings = self.body["settings"].clone();
        super::render::take_executor_timeout(&mut settings);
        if value["session_id"] != self.body["session_id"]
            || !value["revision"].is_u64()
            || !value["url"].is_string()
            || value["ref"] != self.body["ref"]
            || value["settings"] != settings
            || (self.body["ref"].is_string() && !value["target"].is_string())
        {
            return Err(BAD);
        }
        Ok(value)
    }

    pub(crate) fn digest(value: &Value) -> Result<[u8; 32], InferenceError> {
        Ok(Sha256::digest(serde_json::to_vec(value).map_err(|_| BAD)?).into())
    }

    pub(crate) async fn execute(&self, pool: &PgPool) -> Result<Value, InferenceError> {
        let screenshot = self.body["output"] == "screenshot";
        let mut body = self.body.clone();
        if let Some(expected) = self.expected {
            let Some(current) = self.observe().await? else {
                return Ok(self.missing_session());
            };
            if Self::digest(&current)? != expected {
                return Err(InferenceError::Forbidden);
            }
            // The executor repeats the check inside the serialized session operation.
            body["expected_snapshot"] = current;
        }
        // Settings apply to content and decoded image bytes, not the JSON
        // envelope, escaped metadata or base64 transport.
        let raw = match super::render::request(self.operation, body, usize::MAX).await
            .map_err(|_|InferenceError::Unavailable("Browser operation failed. Check the session and destination policy before retrying."))?
        {
            super::render::Reply::Data(raw) => raw,
            super::render::Reply::Failure(message) => return Err(InferenceError::Unavailable(message)),
            super::render::Reply::Refused(code) => {
                let mut result = json!({"error":code});
                if self.operation != "open" {
                    result["session_id"] = self.body["session_id"].clone();
                }
                if self.operation == "close" {
                    result["closed"] = json!(false);
                }
                return Ok(result);
            }
        };
        let result: Value = serde_json::from_slice(&raw).map_err(|_| BAD)?;
        let id = result["session_id"].as_str().ok_or(BAD)?;
        let id = Uuid::parse_str(id).map_err(|_| BAD)?;
        if self.operation != "open" && result["session_id"] != self.body["session_id"] {
            return Err(BAD);
        }
        let owner = (self.work, self.run, self.connection, self.agent);
        if self.operation != "close" {
            let ttl = self.body["settings"]["session_ttl_seconds"].as_u64().ok_or(STORAGE)?;
            owners::track(pool, owner, id, ttl);
            if !result["revision"].is_u64()
                || !result["url"].is_string()
                || !result["title"].is_string()
                || if screenshot {
                    !result["parts"].is_array()
                } else {
                    !result["content"].is_string()
                }
            {
                return Err(BAD);
            }
        } else if result["closed"] == true {
            owners::release(pool, owner, id);
        } else {
            return Err(BAD);
        }
        Ok(result)
    }

    pub(crate) fn refused(result: &Value) -> bool {
        result.get("revision").is_none() && matches!(
            result["error"].as_str(),
            Some("session_not_found" | "dns_failed" | "capacity_reached")
        )
    }

    pub(crate) async fn publish(
        &self,
        tx: &mut Tx<'_>,
        operation: Uuid,
        mut result: Value,
    ) -> Result<Value, InferenceError> {
        if Self::refused(&result) || self.body["output"] != "screenshot" {
            if result.get("parts").is_some() {
                return Err(BAD);
            }
            return Ok(result);
        }
        #[cfg(not(target_os = "linux"))]
        return Err(InferenceError::Forbidden);
        #[cfg(target_os = "linux")]
        {
            use crate::app::file_share::managed;
            use base64::{Engine, engine::general_purpose::STANDARD};
            let root = crate::core::storage::configured_file_root().ok_or(STORAGE)?;
            let settings = &self.body["settings"];
            let mut remaining = settings["screenshot_max_total_bytes"]
                .as_u64()
                .ok_or(STORAGE)?;
            let parts = result["parts"].as_array_mut().ok_or(BAD)?;
            if parts.is_empty()
                || parts.len() as u64 > settings["screenshot_max_tiles"].as_u64().ok_or(STORAGE)?
            {
                return Err(BAD);
            }
            for (index, part) in parts.iter_mut().enumerate() {
                if part["index"] != index {
                    return Err(BAD);
                }
                let data = part.as_object_mut().ok_or(BAD)?.remove("data").ok_or(BAD)?;
                let content = STANDARD
                    .decode(data.as_str().ok_or(BAD)?)
                    .map_err(|_| BAD)?;
                remaining = remaining.checked_sub(content.len() as u64).ok_or(BAD)?;
                let media_type = part["mime_type"].as_str().ok_or(BAD)?;
                let ext = match media_type {
                    "image/jpeg" if content.starts_with(&[255, 216, 255]) => "jpg",
                    "image/png" if content.starts_with(b"\x89PNG\r\n\x1a\n") => "png",
                    _ => return Err(BAD),
                };
                let bytes = content.len();
                let uri = managed::create(
                    tx,
                    &root,
                    managed::Create {
                        id: Uuid::new_v5(&operation, format!("browser:{index}").as_bytes()),
                        agent_id: self.agent,
                        name: &format!("browser-{operation}-{:03}.{ext}", index + 1),
                        media_type,
                        content,
                    },
                )
                .await
                .map_err(|_| STORAGE)?;
                part["bytes"] = json!(bytes);
                part["path"] = json!(uri);
            }
            Ok(result)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_tool_validation_stays_scoped_to_the_registered_operation() {
        let name = "browser_type";
        let schema = browser::schema(name);
        let mut args = json!({"session_id":Uuid::new_v4(),"ref":"e4","text":"synthetic"});
        assert!(validate(name, &json!({}), &args).is_err());
        assert!(validate(name, &schema, &args).is_ok());
        args["text"] = json!("a".repeat(20_001));
        assert!(validate(name, &schema, &args).is_ok());
        for (name, args) in [
            (
                "browser_open",
                json!({"url": format!("https://example.invalid/{}", "u".repeat(4097)),
                                    "viewport_width":4096,"viewport_height":128}),
            ),
            (
                "browser_press",
                json!({"session_id":Uuid::new_v4(),"key":"."}),
            ),
        ] {
            assert!(validate(name, &browser::schema(name), &args).is_ok());
        }
        assert!(validate("browser_click", &schema, &args).is_err());
        args["ref"] = json!("invalid");
        assert!(validate(name, &schema, &args).is_err());
    }

    #[test]
    fn full_browser_observation_binds_the_target_beyond_old_envelope_limits() {
        let id = Uuid::new_v4();
        let plan = Plan {
            agent: 1,
            work: Uuid::new_v4(),
            run: Uuid::new_v4(),
            connection: 2,
            expected: None,
            operation: "action",
            body: json!({"session_id":id, "ref":"e4", "settings":{"executor_timeout_seconds":65.5}}),
        };
        let mut observed = json!({"session_id":id, "revision":1, "url":"https://example.invalid",
            "ref":"e4", "target":"x".repeat(2_000_001), "settings":{}});
        let parsed = plan
            .observation(&serde_json::to_vec(&observed).unwrap())
            .unwrap();
        let digest = Plan::digest(&parsed).unwrap();
        assert_eq!(parsed, observed);
        observed["target"] = json!(format!("{}y", "x".repeat(2_000_000)));
        assert_ne!(Plan::digest(&observed).unwrap(), digest);
        observed["session_id"] = json!(Uuid::new_v4());
        assert!(
            plan.observation(&serde_json::to_vec(&observed).unwrap())
                .is_err()
        );
    }
}
