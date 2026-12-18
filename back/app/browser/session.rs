//! Work-scoped sessions. The executor checks the same owner on every operation.
//! Only private file references and bounded page observations enter the journal.
use super::{render_browser, settings};
use crate::app::{connection::runtime, harness::contracts::InferenceError};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;

const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid browser arguments.");
const BAD: InferenceError = InferenceError::Protocol("Invalid browser response.");
const STORAGE: InferenceError = InferenceError::Storage;
type Tx<'a> = Transaction<'a, Postgres>;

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
        if !jsonschema::validator_for(schema)
            .map_err(|_| STORAGE)?
            .is_valid(&body)
        {
            return Err(INVALID);
        }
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
        body["settings"] = settings(tx).await.map_err(|_| STORAGE)?;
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
        json!({"body": self.body, "expected": self.expected})
    }

    pub(crate) fn require_observation(&mut self, digest: [u8; 32]) {
        self.expected = Some(digest);
    }

    pub(crate) async fn observe(&self) -> Result<Value, InferenceError> {
        let body = json!({
            "action":"inspect", "owner":self.body["owner"], "session_id":self.body["session_id"],
            "ref":self.body["ref"], "settings":self.body["settings"]
        });
        let raw = render_browser("action", body, 160_000)
            .await
            .map_err(|_| BAD)?;
        let value: Value = serde_json::from_slice(&raw).map_err(|_| BAD)?;
        if value["session_id"] != self.body["session_id"]
            || !value["revision"].is_u64()
            || !value["url"].is_string()
            || value["ref"] != self.body["ref"]
            || value["settings"] != self.body["settings"]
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
        let limit = if screenshot {
            self.body["settings"]["screenshot_max_total_bytes"]
                .as_u64()
                .ok_or(STORAGE)?
                .min(100_000_000) as usize
                * 4
                / 3
                + 1_048_576
        } else {
            2_000_000
        };
        let mut body = self.body.clone();
        if let Some(expected) = self.expected {
            let current = self.observe().await?;
            if Self::digest(&current)? != expected {
                return Err(InferenceError::Forbidden);
            }
            // The executor repeats the check inside the serialized session operation.
            body["expected_snapshot"] = current;
        }
        let raw=render_browser(self.operation,body,limit).await
            .map_err(|_|InferenceError::Unavailable("Browser operation failed. Check the session and destination policy before retrying."))?;
        let result: Value = serde_json::from_slice(&raw).map_err(|_| BAD)?;
        let id = result["session_id"].as_str().ok_or(BAD)?;
        if Uuid::parse_str(id).is_err()
            || self.operation != "open" && result["session_id"] != self.body["session_id"]
        {
            return Err(BAD);
        }
        if self.operation == "close" {
            if result["closed"] != true {
                return Err(BAD);
            }
        } else {
            self.watch(pool);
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
        }
        Ok(result)
    }

    pub(crate) async fn publish(
        &self,
        tx: &mut Tx<'_>,
        operation: Uuid,
        mut result: Value,
    ) -> Result<Value, InferenceError> {
        if self.body["output"] != "screenshot" {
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

    fn watch(&self, pool: &PgPool) {
        // Keep one watcher per live owner. The executor's own idle expiry
        // also releases sessions if the backend exits unexpectedly.
        static OWNERS: LazyLock<Mutex<HashMap<(Uuid, Uuid, i32), Instant>>> =
            LazyLock::new(Default::default);
        let id = (self.work, self.run, self.connection);
        let deadline = Instant::now()
            + Duration::from_secs(
                self.body["settings"]["session_ttl_seconds"]
                    .as_u64()
                    .unwrap_or(120)
                    + 60,
            );
        if OWNERS.lock().unwrap().insert(id, deadline).is_some() {
            return;
        }
        let pool = pool.clone();
        let owner = self.body["owner"].clone();
        let agent = self.agent;
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                // Parking an approval releases the active identity. The retry
                // still owns this run until its successor takes over, including
                // the interval between a decision and the next lease.
                let done = sqlx::query_scalar::<_, bool>(
                    "SELECT NOT EXISTS(
                        SELECT FROM work w
                        JOIN connections c ON c.id=$2 AND c.agent_id=w.agent_id AND c.active
                        WHERE w.id=$1 AND w.agent_id=$4 AND w.deleted_at IS NULL
                          AND NOT w.cancel_requested AND w.status NOT IN ('SUCCESS','ERROR')
                          AND (w.data#>>'{_agent_run_identity,request_run_id}'=$3
                            OR (w.status='DISPATCH' AND w.lease_token IS NULL
                              AND NOT (w.data ? '_agent_run_identity')
                              AND EXISTS(
                                SELECT FROM work_attempts p
                                WHERE p.work_id=w.id AND p.attempt_number=w.attempt_count
                                  AND p.status='WAITING_APPROVAL' AND p.finished_at IS NOT NULL
                                  AND w.data#>'{native_retry,previous_attempt}'=to_jsonb(p.id)
                                  AND p.data#>>'{agent_run,request_run_id}'=$3))))",
                )
                .bind(id.0)
                .bind(id.2)
                .bind(id.1.to_string())
                .bind(agent)
                .fetch_one(&pool)
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, "Could not check browser session ownership");
                    false
                });
                {
                    let mut owners = OWNERS.lock().unwrap();
                    if !done && owners.get(&id).is_some_and(|t| *t > Instant::now()) {
                        continue;
                    }
                    owners.remove(&id);
                }
                if done
                    && render_browser("close-owner", json!({"owner":owner}), 4096)
                        .await
                        .is_err()
                {
                    tracing::warn!(
                        "Browser owner cleanup failed. The executor will expire idle sessions."
                    );
                }
                break;
            }
        });
    }
}
