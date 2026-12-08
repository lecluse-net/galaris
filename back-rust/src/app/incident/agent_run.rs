use chrono::{DateTime, Utc};
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use super::{FailureEvent, observe, record};

const DIAGNOSTIC_LIMIT: usize = 8 * 1024;
const FALLBACK: &str = "Agent run failed";
const MASK: &str = "[REDACTED]";

pub(crate) enum RunOrigin {
    Deep {
        session_id: Uuid,
        attempt_id: Uuid,
        attempt_qualified: bool,
    },
    Work {
        work_id: Uuid,
        attempt_id: Uuid,
    },
}

/// Minimal diagnostic prepared by the owner after accepting the exact
/// terminal result. The request payload and ownership proof are never copied.
pub(crate) struct AgentRunFailure<'a> {
    pub run_id: Uuid,
    pub agent_id: i32,
    pub origin: RunOrigin,
    pub driver_code: &'a str,
    pub model_code: &'a str,
    pub request_limit: Option<u32>,
    pub completed_at: DateTime<Utc>,
    pub error: Option<&'a str>,
    pub error_type: Option<&'a str>,
    pub lease: Uuid,
    pub private_inputs: &'a [&'a str],
}

impl AgentRunFailure<'_> {
    pub(crate) async fn capture(self, db: &mut PgConnection) {
        let run = self.run_id;
        let (attempt_id, attempt_qualified, work, work_attempt, deep_session) = match self.origin {
            RunOrigin::Deep {
                session_id,
                attempt_id,
                attempt_qualified,
            } => (attempt_id, attempt_qualified, None, None, Some(session_id)),
            RunOrigin::Work {
                work_id,
                attempt_id,
            } => (attempt_id, true, Some(work_id), Some(attempt_id), None),
        };
        let key = if attempt_qualified {
            format!("agent-run:{run}:attempt:{attempt_id}:terminal")
        } else {
            format!("agent-run:{run}:terminal")
        };
        let lease = self.lease.to_string();
        let compact_lease = self.lease.simple().to_string();
        let ownership_proof = [
            lease.as_str(),
            compact_lease.as_str(),
            &lease.to_ascii_uppercase(),
            &compact_lease.to_ascii_uppercase(),
        ];
        let private = ownership_proof
            .into_iter()
            .chain(self.private_inputs.iter().copied())
            .filter(|value| !value.trim().is_empty());
        let error = self
            .error
            .filter(|value| !value.is_empty())
            .unwrap_or(FALLBACK);
        let error_type = self
            .error_type
            .filter(|name| {
                !name.is_empty()
                    && name.len() <= 80
                    && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                    && !private.clone().any(|value| name.contains(value))
            })
            .unwrap_or("AgentRunError");
        // Keep only complete lines when capped, so the cutoff cannot expose
        // a partial quoted credential. Mask known origin-private strings too.
        let truncated = error.len() > DIAGNOSTIC_LIMIT;
        let preview = if !truncated {
            error
        } else {
            error.as_bytes()[..DIAGNOSTIC_LIMIT]
                .iter()
                .rposition(|&byte| byte == b'\n')
                .and_then(|end| error.get(..end))
                .filter(|text| !text.trim().is_empty())
                .unwrap_or("Agent run failed (diagnostic exceeded capture limit)")
        };
        let mut preview = preview.to_owned();
        for value in private {
            if value.len() < MASK.len() && preview.contains(value) {
                preview = MASK.into();
                break;
            }
            preview = preview.replace(value, MASK);
        }
        let mut request = json!({
            "run_id": run,
            "attempt_id": attempt_id,
            "request_limit": self.request_limit,
            "driver_code": self.driver_code,
            "model_code": self.model_code,
            "agent_id": self.agent_id,
        });
        if let Some(session_id) = deep_session {
            request["deep_session_id"] = json!(session_id);
        }
        if let Some(work_id) = work {
            request["work_id"] = json!(work_id);
        }
        let trace = [
            ("source".into(), json!("agent_run")),
            ("request".into(), request),
            (
                "result".into(),
                json!({
                    "success": false,
                    "error_type": error_type,
                    "error": preview,
                    "error_truncated": truncated,
                }),
            ),
        ]
        .into_iter()
        .collect();
        observe(db, run, async |db| {
            record(
                db,
                FailureEvent {
                    idempotency_key: &key,
                    occurred_at: self.completed_at,
                    phase: "agent_run",
                    error_type,
                    error_message: &preview,
                    will_retry: Some(false),
                    work_id: work,
                    work_attempt_id: work_attempt,
                    agent_id: Some(self.agent_id),
                    run_uuid: Some(run),
                    driver_code: Some(self.driver_code),
                    model_code: Some(self.model_code),
                    trace,
                    ..Default::default()
                },
            )
            .await?;
            Ok(())
        })
        .await;
    }
}
