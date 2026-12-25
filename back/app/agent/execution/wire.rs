//! Frozen v1 contract. The two JSON files are the verbatim schema and synthetic
//! dialogues from _bmad-output/initiative-galaris/agent-execution-v1, pinned here because the
//! server image is built from back/ alone. New fields require a new version.
//!
//! Envelopes retain the validated JSON so omitted fields, empty arrays and a
//! structured output of JSON null survive admission, replay and serialization.
//! They have no mutable accessor. No envelope is a source of authority.

use std::{collections::HashSet, fmt, ops::Deref, sync::LazyLock};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

mod schema;
#[cfg(test)]
mod tests;

const INVALID: &str = "invalid_request";
type Check = Result<(), &'static str>;

static V1: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
    let schema =
        serde_json::from_str(include_str!("wire/schema.json")).expect("execution v1 schema");
    jsonschema::options()
        .should_validate_formats(true)
        .build(&schema)
        .expect("valid execution v1 schema")
});

macro_rules! envelopes {
    ($($name:ident => $kind:literal),+ $(,)?) => {$(
        #[derive(Clone, PartialEq, Serialize, Deserialize)]
        #[serde(try_from = "Value")]
        pub(crate) struct $name(Value);

        impl TryFrom<Value> for $name {
            type Error = &'static str;
            fn try_from(value: Value) -> Result<Self, Self::Error> {
                if value["type"] != $kind {
                    return Err(INVALID);
                }
                validate(&value)?;
                Ok(Self(value))
            }
        }

        impl From<$name> for Value {
            fn from(frame: $name) -> Value {
                frame.0
            }
        }

        impl Deref for $name {
            type Target = Value;
            fn deref(&self) -> &Value {
                &self.0
            }
        }

        impl $name {
            pub(crate) fn request_id(&self) -> Uuid {
                self.0["request_id"].as_str().unwrap().parse().expect("validated v1 UUID")
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                out.debug_struct(stringify!($name))
                    .field("request_id", &self.request_id())
                    .finish_non_exhaustive()
            }
        }
    )+};
}

envelopes! {
    Submit => "submit",
    Get => "get",
    Observe => "observe",
    Command => "command",
    Respond => "respond",
    Admission => "admission",
    Receipt => "receipt",
    Snapshot => "snapshot",
    Event => "event",
    Error => "error",
}

impl Error {
    pub(super) fn failure(request: Uuid, code: &str, stale: Option<(Uuid, i64)>) -> Self {
        let mut frame = serde_json::json!({"type":"error","version":1,
            "request_id":request,"problem":super::problem(code)});
        if let Some((run, revision)) = stale {
            frame["execution_id"] = serde_json::json!(run);
            frame["current_revision"] = serde_json::json!(revision);
        }
        Self(frame)
    }
}

/// Validate a single frame. Cross-frame checks (revision, lease, matching the
/// active wait and producer sequence) belong to the owner of the run.
pub(crate) fn validate(value: &Value) -> Result<(), &'static str> {
    if value.get("version").is_some_and(|version| version != 1) {
        return Err("unsupported_version");
    }
    check(V1.is_valid(value))?;
    match value["type"].as_str() {
        Some("submit") => submit(value),
        Some("respond") => unique(&value["answer"]["answers"], "question_id"),
        Some("receipt") => check(value["execution_id"] != value["successor_id"]),
        Some("event") => {
            let event = &value["event"];
            if let Some(status) = event.get("status") {
                return validate_status(status);
            }
            if let Some(wait) = event["message"].get("wait") {
                validate_wait(wait)?;
            }
            validate_production(value, event)
        }
        Some("snapshot") => {
            validate_status(&value["status"])?;
            if let Some(latest) = value.get("latest") {
                validate_production(value, latest)?;
            }
            let mut blocks = HashSet::new();
            for block in items(&value["blocks"]) {
                let producer = &block["producer"];
                validate_production(value, block)?;
                check(producer["level"] == value["level"])?;
                if let Some(active) = value["status"].get("attempt_id")
                    && let Some(attempt) = producer.get("attempt_id")
                {
                    check(active == attempt)?;
                }
                check(blocks.insert((
                    &producer["call_id"],
                    &producer["attempt_id"],
                    &block["block_id"],
                )))?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn check(condition: bool) -> Check {
    condition.then_some(()).ok_or(INVALID)
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn unique(rows: &Value, field: &str) -> Check {
    let mut keys = HashSet::new();
    check(items(rows).iter().all(|row| keys.insert(&row[field])))
}

fn utc(value: &Value) -> Result<DateTime<Utc>, &'static str> {
    let time = DateTime::parse_from_rfc3339(value.as_str().ok_or(INVALID)?).map_err(|_| INVALID)?;
    check(time.offset().local_minus_utc() == 0)?;
    Ok(time.with_timezone(&Utc))
}

fn submit(frame: &Value) -> Check {
    let content = &frame["content"];
    let mut proposals = HashSet::new();
    let mut resolved = HashSet::new();
    let mut current = 0;
    for prompt in items(&content["prompts"]) {
        match prompt["kind"].as_str() {
            Some("current") => current += 1,
            Some("tool_call") => check(proposals.insert(&prompt["proposal"]["proposal_id"]))?,
            Some("tool_result") => {
                let id = &prompt["proposal_id"];
                check(proposals.contains(id) && resolved.insert(id))?;
            }
            _ => {}
        }
    }
    check(current == 1)?;
    unique(&content["tools"], "name")?;
    unique(&content["skills"], "code")?;
    unique(&frame["output"]["questions"], "key")?;
    if let Some(deadline) = frame["limits"].get("deadline_at") {
        utc(deadline)?;
    }
    for tool in items(&content["tools"]) {
        schema::local(&tool["arguments_schema"])?;
        if let Some(result) = tool.get("result_schema") {
            schema::local(result)?;
        }
    }
    if let Some(output) = frame["output"].get("schema") {
        schema::local(output)?;
    }
    Ok(())
}

fn validate_production(frame: &Value, event: &Value) -> Check {
    let producer = &event["producer"];
    check(producer["level"] == "llm_call" || producer["call_id"] == frame["execution_id"])?;
    if let Some(result) = event.get("result") {
        unique(&result["proposals"], "proposal_id")?;
        unique(&result["effects"], "operation_id")?;
        validate_waits(&result["waits"])?;
    }
    Ok(())
}

fn validate_wait(wait: &Value) -> Check {
    if let Some(expiry) = wait.get("expires_at") {
        utc(expiry)?;
    }
    unique(&wait["questions"], "question_id")
}

fn validate_waits(waits: &Value) -> Check {
    unique(waits, "wait_id")?;
    items(waits).iter().try_for_each(validate_wait)
}

fn validate_status(status: &Value) -> Check {
    validate_waits(&status["waits"])?;
    let allowed: &[&str] = match status["state"].as_str() {
        Some("prepared") => &["start", "stop"],
        Some("running" | "queued" | "waiting") => &["pause", "stop"],
        Some("paused" | "interrupted") => &["resume", "stop"],
        Some("pausing" | "stopping") => &["stop"],
        Some("completed" | "failed" | "cancelled") => &["replay"],
        _ => return Err(INVALID),
    };
    check(
        items(&status["actions"])
            .iter()
            .all(|action| action.as_str().is_some_and(|name| allowed.contains(&name))),
    )
}

/// Compare an already validated Respond answer with the server-owned wait.
/// The caller checks the current actor, wait ID and revision under its lock.
#[cfg(test)]
pub(crate) fn validate_answer(wait: &Value, answer: &Value) -> Result<(), &'static str> {
    if let Some(expiry) = wait.get("expires_at")
        && utc(expiry)? <= Utc::now()
    {
        return Err("wait_closed");
    }
    match wait["kind"].as_str() {
        Some("approval") => {
            check(answer["kind"] == "approval")?;
            if answer["remember"] == true && wait["allow_remember"] != true {
                return Err("forbidden");
            }
        }
        Some("clarification") => {
            check(answer["kind"] == "clarification")?;
            let questions = items(&wait["questions"]);
            let answers = items(&answer["answers"]);
            check(!questions.is_empty() && answers.len() == questions.len())?;
            let mut remaining = std::collections::HashMap::new();
            for question in questions {
                check(
                    remaining
                        .insert(&question["question_id"], question)
                        .is_none(),
                )?;
            }
            for item in answers {
                let question = remaining.remove(&item["question_id"]).ok_or(INVALID)?;
                if let Some(choices) = question.get("choices") {
                    check(items(choices).contains(&item["value"]))?;
                }
            }
        }
        _ => return Err("wait_closed"),
    }
    Ok(())
}
