//! Projection of physical calls for the existing supervision API.

use chrono::{DateTime, NaiveDate, Utc};
use futures_util::{Stream, TryStreamExt};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use super::document_summary::PRIVATE_REQUEST_FIELD;
use crate::core::{authorize, user::Actor};
pub(crate) mod inspection;
mod queries;
pub(super) mod tools;
pub(super) use queries::{History, Page, Selection, history, list, preview};

pub(crate) const ACCESS: &[&str] = &["LLM_CALL_ACCESS", "LLM_CALL_CONTROL"];

pub(crate) async fn call_access(
    db: &mut PgConnection,
    actor: &Actor,
) -> Result<(bool, bool), sqlx::Error> {
    access(db, actor, ACCESS).await
}

pub(super) async fn access(
    db: &mut PgConnection,
    actor: &Actor,
    required: &[&str],
) -> Result<(bool, bool), sqlx::Error> {
    let codes = [required, &["AGENT_MANAGE_ALL"]].concat();
    let grants = authorize::granted_codes_in(db, actor, &codes).await?;
    Ok((
        required.iter().any(|code| grants.contains(*code)),
        grants.contains("AGENT_MANAGE_ALL"),
    ))
}

const RUNNING_SQL: &str = concat!(
    include_str!("call_visibility.sql"),
    include_str!("running_calls.sql"),
    include_str!("physical_call_projection.sql"),
    "ORDER BY c.started_at DESC, c.id DESC",
);
const VOICE_TURN_SQL: &str = concat!(
    include_str!("voice_turn_calls.sql"),
    include_str!("physical_call_projection.sql"),
    "ORDER BY c.started_at ASC, c.id ASC",
);
const VOICE_COUNT_SQL: &str = concat!(
    include_str!("voice_turn_calls.sql"),
    "SELECT conversation_round_id, count(*) FROM visible GROUP BY conversation_round_id",
);
const NOTICE_SQL: &str = concat!(
    include_str!("call_visibility.sql"),
    "SELECT EXISTS(SELECT FROM supervisable_calls WHERE id = $3)",
);

#[derive(FromRow, Serialize)]
pub(crate) struct CallRead {
    id: Uuid,
    inference_attempt_id: Option<Uuid>,
    api_token_label: Option<String>,
    requester_user_id: Option<i32>,
    work_id: Option<Uuid>,
    work_attempt_id: Option<Uuid>,
    agent_run_id: Option<Uuid>,
    conversation_round_id: Option<Uuid>,
    deep_session_id: Option<Uuid>,
    deep_submission_id: Option<Uuid>,
    deep_room_id: Option<Uuid>,
    process_run_id: Option<Uuid>,
    correlation_ref: Option<String>,
    purpose: Option<String>,
    agent_id: Option<i32>,
    llm_id: Option<i32>,
    fallback_profile_id: Option<i32>,
    fallback_from_llm_id: Option<i32>,
    fallback_reason: Option<String>,
    work_label: Option<String>,
    work_status: Option<String>,
    agent_name: Option<String>,
    agent_code: Option<String>,
    process_label: Option<String>,
    provider_name: String,
    provider_code: Option<String>,
    requested_model: String,
    effective_model: String,
    reasoning_effort: Option<String>,
    status: String,
    stream: bool,
    request_messages: Value,
    prompt: String,
    system_prompt: String,
    response_text: String,
    reasoning: String,
    tool_calls: Value,
    raw_response: String,
    finish_reason: Option<String>,
    usage: Value,
    input_tokens: i32,
    output_tokens: i32,
    total_tokens: i32,
    cache_read_tokens: i32,
    cache_write_tokens: i32,
    reasoning_tokens: i32,
    cost: f64,
    inference_cost: f64,
    cost_estimated: bool,
    upstream_request_id: Option<String>,
    error: Option<String>,
    started_at: DateTime<Utc>,
    first_token_at: Option<DateTime<Utc>>,
    completed_at: Option<DateTime<Utc>>,
    duration: f64,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    #[sqlx(skip)]
    call_type: &'static str,
}

#[derive(FromRow)]
struct RawCall {
    #[sqlx(flatten)]
    call: CallRead,
    task_objective: Option<String>,
}

pub(super) async fn running(
    db: &mut PgConnection,
    owner: Option<i32>,
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
    deep_room: Option<Uuid>,
    limit: i64,
) -> Result<Vec<CallRead>, sqlx::Error> {
    let rows = sqlx::query_as::<_, RawCall>(RUNNING_SQL)
        .bind(owner)
        .bind(PRIVATE_REQUEST_FIELD)
        .bind(from)
        .bind(to)
        .bind(deep_room)
        .bind(limit)
        .fetch_all(&mut *db)
        .await?;
    RawCall::page(db, rows).await
}

pub(crate) async fn archived_notice(
    db: &mut PgConnection,
    owner: Option<i32>,
    id: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(concat!(
        include_str!("call_visibility.sql"),
        "SELECT EXISTS(SELECT FROM scoped_calls WHERE id=$3 AND deleted_at IS NOT NULL)",
    ))
    .bind(owner)
    .bind(PRIVATE_REQUEST_FIELD)
    .bind(id)
    .fetch_one(db)
    .await
}

/// Authorize an opaque invalidation after commit. Terminal calls remain
/// visible to this check so readers can remove them from their active list.
pub(crate) async fn visible_notice(
    db: &mut PgConnection,
    owner: Option<i32>,
    id: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(NOTICE_SQL)
        .bind(owner)
        .bind(PRIVATE_REQUEST_FIELD)
        .bind(id)
        .fetch_one(db)
        .await
}

/// Stream the public projection for one Voice turn already authorized by the
/// Voice owner. The supplied session and agent belong to that same snapshot.
pub(crate) fn voice_turn_calls(
    db: &mut PgConnection,
    turn: Uuid,
    session: Uuid,
    agent: i32,
) -> impl Stream<Item = Result<CallRead, sqlx::Error>> + '_ {
    sqlx::query_as::<_, RawCall>(VOICE_TURN_SQL)
        .bind(vec![turn])
        .bind(PRIVATE_REQUEST_FIELD)
        .bind(session)
        .bind(agent)
        .fetch(db)
        .map_ok(RawCall::public)
}

/// Count only exportable calls on the already-authorized Voice turns. The
/// count itself must not disclose a private or foreign call.
pub(crate) async fn voice_turn_call_counts(
    db: &mut PgConnection,
    turns: &[Uuid],
) -> Result<Vec<(Uuid, i64)>, sqlx::Error> {
    sqlx::query_as(VOICE_COUNT_SQL)
        .bind(turns)
        .bind(PRIVATE_REQUEST_FIELD)
        .bind(None::<Uuid>)
        .bind(None::<i32>)
        .fetch_all(db)
        .await
}

impl RawCall {
    /// Resolve only the page selected by the live supervision predicates.
    async fn page(db: &mut PgConnection, rows: Vec<Self>) -> Result<Vec<CallRead>, sqlx::Error> {
        let ids = rows
            .iter()
            // Claude may have a detached parent. A standalone portrait or
            // dictation instead uses the authorized call's own file reference.
            .filter(|row| {
                row.call.inference_attempt_id.is_some()
                    || row.call.agent_run_id.is_some()
                    || matches!(
                        row.call.purpose.as_deref(),
                        Some("image.generation" | "audio.transcription")
                    )
            })
            .map(|row| row.call.id)
            .collect::<Vec<_>>();
        if ids.is_empty() {
            return Ok(rows.into_iter().map(Self::public).collect());
        }
        let mut details = super::store::hydrate_traces(db, &ids).await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let trace = details.remove(&row.call.id);
                row.detail(trace)
            })
            .collect())
    }

    fn detail(mut self, trace: Option<Value>) -> CallRead {
        if let Some(mut trace) = trace {
            self.call.prompt = trace["prompt"].as_str().unwrap_or_default().to_owned();
            self.call.system_prompt = trace["system_prompt"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            self.call.request_messages = trace["request_messages"].take();
            self.call.response_text = trace["response_text"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
        }
        self.public()
    }

    fn public(self) -> CallRead {
        let Self {
            mut call,
            task_objective,
        } = self;
        if let Some(objective) = task_objective
            .as_deref()
            .map(trim)
            .filter(|text| !text.is_empty())
        {
            call.prompt = objective.to_owned();
        }
        if call
            .fallback_reason
            .as_deref()
            .is_some_and(super::store::legacy_connection_denial)
        {
            call.fallback_reason = Some(super::store::CONNECTION_FALLBACK_REASON.into());
        }
        if call
            .error
            .as_deref()
            .is_some_and(super::store::legacy_connection_denial)
        {
            call.error = Some(
                crate::app::inference::contracts::InferenceError::ConnectionDenied.to_string(),
            );
        }
        call.agent_name = call.agent_name.map(|name| trim(&name).to_owned());
        call.response_text = trim(&call.response_text).to_owned();
        call.reasoning = trim(&call.reasoning).to_owned();
        call.tool_calls = Value::Array(
            call.tool_calls
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(clean_tool)
                .collect(),
        );
        let system = call.system_prompt.to_lowercase();
        call.call_type = match call.purpose.as_deref() {
            Some("agent.dispatch") => "dispatch",
            Some("agent.planning" | "agent.planning_recovery") => "planning",
            Some("agent.synthesis") => "synthesis",
            _ => call_type(&call.request_messages, &system),
        };
        if call.purpose.is_none() {
            call.purpose = legacy_purpose(&call.request_messages, &system).map(str::to_owned);
        }
        call
    }
}

fn trim(value: &str) -> &str {
    value.trim_matches(|c: char| c.is_whitespace() || matches!(c, '\u{001c}'..='\u{001f}'))
}

fn call_type(messages: &Value, system: &str) -> &'static str {
    // Older traces inferred the category from the same structural markers.
    let mut pending = vec![messages];
    while let Some(node) = pending.pop() {
        match node {
            Value::Array(values) => pending.extend(values),
            Value::Object(object) => {
                if matches!(
                    object.get("type").and_then(Value::as_str),
                    Some("image" | "image_url" | "input_image")
                ) {
                    return "vision";
                }
                pending.extend(object.values());
            }
            _ => {}
        }
    }
    [
        (
            "you maintain the durable markdown tracking",
            "goal_tracking",
        ),
        ("you maintain the durable html tracking", "goal_tracking"),
        ("you decide whether a long-running goal", "goal_tracking"),
        ("you are the main dispatcher", "dispatch"),
        ("you are the planner", "planning"),
        ("you synthesize the overall result", "synthesis"),
    ]
    .into_iter()
    .find(|(marker, _)| system.contains(marker))
    .map_or("chat", |(_, category)| category)
}

fn legacy_purpose(messages: &Value, system: &str) -> Option<&'static str> {
    let markers = [
        ("same_topic_probability", "dream.topic_continuity"),
        (
            "high-precision durable-memory detector",
            "dream.memory_extraction",
        ),
        (
            "produce cautious, reusable lessons",
            "dream.task_outcome_reflection",
        ),
        ("you are the main dispatcher", "agent.dispatch"),
        ("you are the planner", "agent.planning"),
        ("you synthesize the overall result", "agent.synthesis"),
        (
            "you maintain the durable markdown tracking",
            "goal.tracking",
        ),
    ];
    if let Some((_, purpose)) = markers
        .into_iter()
        .find(|(marker, _)| system.contains(marker))
    {
        return Some(purpose);
    }
    let mut combined = system.to_owned();
    for message in messages
        .as_array()
        .into_iter()
        .flatten()
        .filter(|value| value.is_object())
    {
        combined.push('\n');
        combined.push_str(&content_text(&message["content"]).to_lowercase());
    }
    if combined.contains("reuse stage:") && combined.contains("topic_id") {
        Some("dream.topic_reuse")
    } else if combined.contains("creation stage:") && combined.contains("topic") {
        Some("dream.topic_creation")
    } else {
        None
    }
}

fn content_text(value: &Value) -> String {
    match value {
        Value::String(value) => value.clone(),
        Value::Null => String::new(),
        Value::Array(values) => values
            .iter()
            .filter_map(|item| match item {
                Value::Null => None,
                Value::Object(part) => part
                    .get("text")
                    .filter(|text| !text.is_null() && text.as_str() != Some(""))
                    .or_else(|| part.get("content"))
                    .filter(|text| !text.is_null() && text.as_str() != Some(""))
                    .map(content_text),
                item => Some(content_text(item)),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        value => value.to_string(),
    }
}

fn parse_arguments(value: Value) -> Value {
    match value {
        Value::String(encoded) => {
            serde_json::from_str(&encoded).unwrap_or_else(|_| json!({"_raw": encoded}))
        }
        Value::Null => json!({}),
        value => value,
    }
}

fn clean_tool(raw: &Value) -> Option<Value> {
    let mut tool = raw.as_object()?.clone();
    let mut arguments = tool.remove("arguments").unwrap_or(Value::Null);
    if tool.get("name").and_then(Value::as_str) == Some("tool_call") {
        let bridge = parse_arguments(arguments.clone());
        if let Some(name) = bridge["name"]
            .as_str()
            .map(trim)
            .filter(|name| !name.is_empty())
        {
            let mut underlying_name = name;
            while let Some(stripped) = underlying_name.strip_prefix("mcp__galaris__") {
                underlying_name = stripped;
            }
            tool.insert("name".into(), json!(underlying_name));
            let parsed = parse_arguments(bridge["arguments"].clone());
            arguments = if parsed.is_object() {
                parsed
            } else {
                json!({"value": parsed})
            };
        }
    }
    let arguments = arguments.as_object().cloned().unwrap_or_default();
    if let Some(result) = tool.get_mut("result") {
        let text = content_text(result);
        let text = trim(&text);
        if text.is_empty() && arguments.is_empty() {
            return None;
        }
        *result = json!(text);
    }
    tool.insert("arguments".into(), Value::Object(arguments));
    Some(Value::Object(tool))
}

/// Only for a Dream receipt already authorized for global monitoring. Explicit
/// correlation always wins, even when all correlated traces are private.
pub(crate) async fn dream_receipt_calls(
    db: &mut PgConnection,
    correlation: &str,
    start: DateTime<Utc>,
    finish: DateTime<Utc>,
    legacy_work: Option<Uuid>,
    allow_legacy: bool,
) -> Result<Vec<CallRead>, sqlx::Error> {
    const SQL: &str = concat!(
        include_str!("call_visibility.sql"),
        ", visible AS (
            SELECT id FROM supervisable_calls
            WHERE correlation_ref = $3
               OR ($7::boolean AND correlation_ref IS NULL
                   AND NOT EXISTS (SELECT FROM public.llm_calls
                       WHERE correlation_ref = $3 AND deleted_at IS NULL)
                   AND started_at BETWEEN $4 AND $5 AND agent_run_id IS NULL
                   AND conversation_round_id IS NULL AND process_run_id IS NULL
                   AND work_id IS NOT DISTINCT FROM $6::uuid)
        ) ",
        include_str!("physical_call_projection.sql"),
        "ORDER BY c.started_at DESC, c.id DESC"
    );
    sqlx::query_as::<_, RawCall>(SQL)
        .bind(None::<i32>)
        .bind(PRIVATE_REQUEST_FIELD)
        .bind(correlation)
        .bind(start)
        .bind(finish)
        .bind(legacy_work)
        .bind(allow_legacy)
        .fetch(db)
        .map_ok(RawCall::public)
        .try_collect()
        .await
}

/// Document Data reports use only matching live traces in the manager's scope.
pub(crate) async fn agent_data_usages(
    db: &mut PgConnection,
    uris: &[String],
    user: i32,
    global: bool,
    size: i64,
    offset: i64,
) -> Result<(i64, Value), sqlx::Error> {
    sqlx::query_as(include_str!("call_read/agent_data_usages.sql"))
        .bind(uris)
        .bind(user)
        .bind(global)
        .bind(size)
        .bind(offset)
        .fetch_one(db)
        .await
}
