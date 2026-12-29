use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{FailureEvent, observe, record};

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

fn lease_proofs(lease: Uuid) -> [String; 4] {
    let full = lease.to_string();
    let compact = lease.simple().to_string();
    [
        full.to_ascii_uppercase(),
        compact.to_ascii_uppercase(),
        full,
        compact,
    ]
}

fn masked_diagnostic<'a>(error: &str, private: impl Iterator<Item = &'a str>) -> String {
    // Redact credentials before a short private value can break up a key.
    // Compute the union of the matches in the original diagnostic. Replacing
    // one private value must not reveal the tail of an overlapping one.
    let clean = super::sanitizer::clean_text(error);
    let mut secrets: Vec<_> = private
        .map(super::sanitizer::clean_text)
        .filter(|value| !value.is_empty() && clean.contains(value))
        .collect();
    if secrets.is_empty() {
        return clean;
    }
    secrets.sort_unstable();
    secrets.dedup();
    let mut result = String::new();
    let mut end = 0;
    for (start, _) in clean.char_indices() {
        for secret in &secrets {
            if clean[start..].starts_with(secret) {
                if start >= end {
                    result.push_str(&clean[end..start]);
                    result.push_str(MASK);
                }
                end = end.max(start + secret.len());
            }
        }
    }
    result.push_str(&clean[end..]);
    result
}

impl AgentRunFailure<'_> {
    /// Apply the incident protections before an owner copies a failure to
    /// a visible Work summary, even if incident capture is unavailable.
    pub(crate) fn public_message(error: &str, lease: Uuid, private_inputs: &[&str]) -> String {
        let ownership = lease_proofs(lease);
        let private = ownership
            .iter()
            .map(String::as_str)
            .chain(private_inputs.iter().copied())
            .filter(|value| !value.trim().is_empty());
        masked_diagnostic(error, private)
    }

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
        let ownership_proof = lease_proofs(self.lease);
        let private = ownership_proof
            .iter()
            .map(String::as_str)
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
                    && !name.contains(['\n', '\r', '\0'])
                    && super::sanitizer::clean_text(name) == *name
                    && !private.clone().any(|value| name.contains(value))
            })
            .unwrap_or("AgentRunError");
        let preview = masked_diagnostic(error, private);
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
        let mut trace: serde_json::Map<String, Value> = [
            ("source".into(), json!("agent_run")),
            ("request".into(), request),
            (
                "result".into(),
                json!({
                    "success": false,
                    "error_type": error_type,
                    "error": preview,
                    "error_truncated": false,
                }),
            ),
        ]
        .into_iter()
        .collect();
        observe(db, run, async |db| {
            // Correlation only. The last call may have succeeded before the
            // driver failed, and its arguments and results remain sealed.
            if let Some(work_id) = work
                && let Some(last) = sqlx::query_scalar::<_, Value>(
                    "SELECT jsonb_build_object(
                        'id', id, 'status', status, 'provider_code', provider_code,
                        'duration', duration, 'finish_reason', finish_reason,
                        'tools', (SELECT jsonb_agg(jsonb_build_object(
                            'name', t->>'name', 'status', t->>'status'))
                            FROM jsonb_array_elements(CASE WHEN jsonb_typeof(tool_calls)='array'
                                THEN tool_calls ELSE '[]'::jsonb END) t
                            WHERE t->>'name' ~ '^(browser|file)_[a-z_]+$'
                              AND t->>'status' IN ('pending','completed','rejected')))
                     FROM llm_calls WHERE agent_run_id=$1 AND work_id=$2 AND agent_id=$3 AND work_attempt_id=$4
                     ORDER BY created_at DESC,id DESC LIMIT 1",
                ).bind(run).bind(work_id).bind(self.agent_id).bind(attempt_id).fetch_optional(&mut *db).await?
            {
                trace.insert("last_llm_call".into(), last);
            }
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
