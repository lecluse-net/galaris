//! Public read of the durable call journal, separate from inference and its credentials.

use std::collections::BTreeMap;

use galaris_database::{Error, PgConnection, PgRow, Row, query};
use serde::Serialize;
use serde_json::{Map, Value, json};

pub const READ_PRIVILEGES: &[&str] = &["LLM_CALL_ACCESS", "LLM_CALL_CONTROL"];

pub struct Filters {
    pub task_id: Option<String>,
    pub task_ids: Option<Vec<String>>,
    pub agent_run_ids: Option<Vec<String>>,
    pub task_attempt_id: Option<String>,
    pub conversation_round_id: Option<String>,
    pub deep_room_id: Option<String>,
    pub process_run_id: Option<String>,
    pub limit: i64,
}

pub struct MonitorFilters {
    pub date_from: Option<String>,
    pub date_to: Option<String>,
    pub deep_room_id: Option<String>,
}

#[derive(Serialize)]
pub struct HistoryPage {
    items: Vec<Value>,
    total: i64,
    page: i64,
    page_size: i64,
    summary: Summary,
}

#[derive(Serialize)]
struct Summary {
    running: i64,
    completed: i64,
    errors: i64,
    total_cost: f64,
    total_inference_cost: f64,
}

/// Filter before retrieving provider data. Management always comes from the
/// authenticated role and the Agent's current manager, never room/team membership,
/// call budget attribution, or a requester's recorded user id.
pub async fn read(
    db: &mut PgConnection,
    user: i32,
    global_manager: bool,
    filters: Filters,
) -> Result<Vec<Value>, Error> {
    let sql = call_selection(COLLECTION, "c.started_at DESC", "LIMIT $10");
    let rows = query(&sql)
        .bind(user)
        .bind(global_manager)
        .bind(filters.task_id)
        .bind(filters.task_ids)
        .bind(filters.agent_run_ids)
        .bind(filters.task_attempt_id)
        .bind(filters.conversation_round_id)
        .bind(filters.deep_room_id)
        .bind(filters.process_run_id)
        .bind(filters.limit)
        .fetch_all(db)
        .await?;
    project(rows.into_iter().rev())
}

pub async fn read_running(
    db: &mut PgConnection,
    user: i32,
    global_manager: bool,
    filters: MonitorFilters,
    limit: i64,
) -> Result<Vec<Value>, Error> {
    let filter = format!("{MONITOR_FILTERS} AND c.status = 'running'");
    let sql = call_selection(&filter, MONITOR_ORDER, "LIMIT $6");
    let rows = query(&sql)
        .bind(user)
        .bind(global_manager)
        .bind(filters.date_from)
        .bind(filters.date_to)
        .bind(filters.deep_room_id)
        .bind(limit)
        .fetch_all(db)
        .await?;
    project(rows.into_iter())
}

/// Both reads run on the caller's repeatable-read snapshot. Archived calls no
/// longer count as trace rows but their recorded cost still belongs to history.
pub async fn read_history(
    db: &mut PgConnection,
    user: i32,
    global_manager: bool,
    filters: MonitorFilters,
    page: i64,
    page_size: i64,
    errors_only: bool,
) -> Result<HistoryPage, Error> {
    let history = if errors_only {
        HISTORY_ERRORS
    } else {
        HISTORY_ALL
    };
    let totals_sql = format!(
        "{MANAGED}
        SELECT count(*) FILTER (WHERE c.deleted_at IS NULL AND {history}) AS total,
               count(*) FILTER (WHERE c.deleted_at IS NULL AND c.status = 'running') AS running,
               count(*) FILTER (WHERE c.deleted_at IS NULL AND c.status = 'completed') AS completed,
               count(*) FILTER (WHERE c.deleted_at IS NULL AND {HISTORY_ERRORS}) AS errors,
               coalesce(sum(c.cost), 0)::float8 AS total_cost,
               coalesce(sum(c.inference_cost), 0)::float8 AS total_inference_cost
        FROM public.llm_calls c WHERE {MONITOR_FILTERS} AND {CALL_SCOPE}"
    );
    let totals = query(&totals_sql)
        .bind(user)
        .bind(global_manager)
        .bind(filters.date_from.as_deref())
        .bind(filters.date_to.as_deref())
        .bind(filters.deep_room_id.as_deref())
        .fetch_one(&mut *db)
        .await?;
    let filter = format!("{MONITOR_FILTERS} AND {history}");
    let sql = call_selection(&filter, MONITOR_ORDER, "LIMIT $6 OFFSET $7");
    let rows = query(&sql)
        .bind(user)
        .bind(global_manager)
        .bind(filters.date_from)
        .bind(filters.date_to)
        .bind(filters.deep_room_id)
        .bind(page_size)
        .bind(page.saturating_sub(1).saturating_mul(page_size))
        .fetch_all(db)
        .await?;
    Ok(HistoryPage {
        items: project(rows.into_iter())?,
        total: totals.try_get("total")?,
        page,
        page_size,
        summary: Summary {
            running: totals.try_get("running")?,
            completed: totals.try_get("completed")?,
            errors: totals.try_get("errors")?,
            total_cost: totals.try_get("total_cost")?,
            total_inference_cost: totals.try_get("total_inference_cost")?,
        },
    })
}

pub async fn read_one(
    db: &mut PgConnection,
    user: i32,
    global_manager: bool,
    id: &str,
) -> Result<Option<Value>, Error> {
    let sql = call_selection("c.id = $3::text::uuid", MONITOR_ORDER, "");
    let row = query(&sql)
        .bind(user)
        .bind(global_manager)
        .bind(id)
        .fetch_optional(db)
        .await?;
    Ok(project(row.into_iter())?.pop())
}

fn project(rows: impl ExactSizeIterator<Item = PgRow>) -> Result<Vec<Value>, Error> {
    let mut calls = Vec::with_capacity(rows.len());
    let mut legacy_rounds = BTreeMap::new();
    for row in rows {
        let body: &str = row.try_get("public_call")?;
        let mut call: Value =
            serde_json::from_str(body).map_err(|error| Error::Decode(Box::new(error)))?;
        let kind = call_type(&call["request_messages"], text(&call["system_prompt"]));
        call["call_type"] = json!(kind);
        if call["purpose"].is_null() {
            let purpose = infer_purpose(&call["request_messages"], text(&call["system_prompt"]));
            call["purpose"] = json!(purpose);
        }
        // The historical serializer repairs the presentation of every returned
        // call for a round if one of them uses the old untyped round purpose.
        if call["task_id"].is_null()
            && matches!(call["purpose"].as_str(), None | Some("agent.exec"))
            && let Some(id) = call["conversation_round_id"].as_str()
            && let Some(voice) = row.try_get::<Option<bool>, _>("round_is_voice")?
        {
            legacy_rounds.insert(
                id.to_owned(),
                if voice {
                    "conversation.audio"
                } else {
                    "conversation.text"
                },
            );
        }
        for field in [
            "started_at",
            "first_token_at",
            "completed_at",
            "created_at",
            "updated_at",
        ] {
            if let Some(stamp) = call[field]
                .as_str()
                .and_then(|stamp| stamp.strip_suffix(".000000Z"))
            {
                call[field] = json!(format!("{stamp}Z"));
            }
        }
        for field in ["response_text", "reasoning"] {
            call[field] = json!(trim(text(&call[field])));
        }
        if let Some(name) = call["agent_name"].as_str() {
            call["agent_name"] = json!(trim(name));
        }
        let tools: Vec<Value> = call["tool_calls"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(clean_tool)
            .collect();
        call["tool_calls"] = json!(tools);
        calls.push((call, row.try_get::<Option<String>, _>("task_objective")?));
    }
    Ok(calls
        .into_iter()
        .map(|(mut call, objective)| {
            if let Some(purpose) = call["conversation_round_id"]
                .as_str()
                .and_then(|id| legacy_rounds.get(id))
            {
                call["purpose"] = json!(purpose);
            }
            if call["purpose"] == "agent.exec"
                && call["usage"]["trace_retention"] != "expired"
                && let Some(objective) = objective
                    .as_deref()
                    .map(trim)
                    .filter(|objective| !objective.is_empty())
            {
                call["prompt"] = json!(objective);
            }
            call
        })
        .collect())
}

fn call_selection(filter: &str, order: &str, bounds: &str) -> String {
    format!(
        "{MANAGED}, selected AS MATERIALIZED (
        SELECT c.* FROM public.llm_calls c
        WHERE c.deleted_at IS NULL AND {filter} AND {CALL_SCOPE}
        ORDER BY {order} {bounds}
    ) {PROJECTION} ORDER BY {order}"
    )
}

const MANAGED: &str = r#"
WITH managed AS MATERIALIZED (
    SELECT id FROM public.agents
    WHERE NOT $2::boolean AND user_id=$1 AND deleted_at IS NULL
)"#;

const COLLECTION: &str = r#"
      ($3::text IS NULL OR c.task_id=$3::text::uuid)
      AND ($4::text[] IS NULL OR c.task_id=ANY($4::text[]::uuid[]))
      AND (($3::text IS NULL AND $4::text[] IS NULL)
           OR (c.correlation_ref IS NULL
               AND (c.process_run_id IS NULL OR c.purpose IN (
                   'agent.exec','agent.dispatch','agent.planning','agent.planning_recovery','agent.synthesis')))
           OR (c.task_attempt_id IS NOT NULL AND c.correlation_ref =
               concat('task:', c.task_id, ':attempt:', c.task_attempt_id)))
      AND ($5::text[] IS NULL OR c.agent_run_id=ANY($5::text[]::uuid[]))
      AND ($6::text IS NULL OR c.task_attempt_id=$6::text::uuid)
      AND ($7::text IS NULL OR c.conversation_round_id=$7::text::uuid)
      AND ($8::text IS NULL OR EXISTS(
          SELECT FROM public.deep_sessions ds WHERE ds.id=c.deep_session_id AND ds.room_id=$8::text::uuid
      ))
      AND ($9::text IS NULL OR c.process_run_id=$9::text::uuid)"#;

const CALL_SCOPE: &str = r#"
      ($2::boolean OR c.agent_id IN (SELECT id FROM managed)
           OR EXISTS (SELECT FROM public.tasks t
               WHERE t.id=c.task_id AND t.deleted_at IS NULL AND t.agent_id IN (SELECT id FROM managed))
           OR EXISTS (SELECT FROM public.conversation_rounds r
               JOIN public.messenger_rooms mr ON mr.id=r.room_id AND mr.deleted_at IS NULL
               JOIN public.connections co ON co.id=mr.connection_id
               WHERE r.id=c.conversation_round_id AND co.agent_id IN (SELECT id FROM managed))
           OR EXISTS (SELECT FROM public.process_runs p
               WHERE p.id=c.process_run_id AND p.deleted_at IS NULL
                 AND p.launcher_agent_id IN (SELECT id FROM managed)))"#;

const MONITOR_FILTERS: &str = r#"
      ($3::text IS NULL OR c.started_at >= ($3::text::date::timestamp AT TIME ZONE 'UTC'))
      AND ($4::text IS NULL OR c.started_at < (($4::text::date + 1)::timestamp AT TIME ZONE 'UTC'))
      AND ($5::text IS NULL OR EXISTS(
          SELECT FROM public.deep_sessions ds WHERE ds.id=c.deep_session_id AND ds.room_id=$5::text::uuid
      ))"#;
const MONITOR_ORDER: &str = "c.started_at DESC, c.id DESC";
const HISTORY_ALL: &str = "c.status != 'running'";
const HISTORY_ERRORS: &str = "c.status NOT IN ('running','completed','cancelled')";

// Prefer an allowlist over serializing the table. No billing user or
// provider-credential table participates in the public projection.
const PROJECTION: &str = r#"
SELECT to_jsonb(projected)::text AS public_call,
       t.objective AS task_objective,
       CASE WHEN r.id IS NOT NULL THEN r.voice_session_id IS NOT NULL END AS round_is_voice
FROM selected c
LEFT JOIN public.tasks t ON t.id=c.task_id AND t.deleted_at IS NULL
LEFT JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
LEFT JOIN public.conversation_rounds r ON r.id=c.conversation_round_id
LEFT JOIN public.deep_sessions d ON d.id=c.deep_session_id
LEFT JOIN public.process_runs p ON p.id=c.process_run_id AND p.deleted_at IS NULL
LEFT JOIN public.process_definitions pd ON pd.id=p.process_id AND pd.deleted_at IS NULL
CROSS JOIN LATERAL (
    SELECT c.id,c.inference_attempt_id,c.api_token_label,c.requester_user_id,
           c.task_id,c.task_attempt_id,c.agent_run_id,c.conversation_round_id,c.deep_session_id,
           c.deep_submission_id,d.room_id AS deep_room_id,c.process_run_id,c.correlation_ref,
           c.purpose,c.agent_id,c.llm_id,c.fallback_profile_id,c.fallback_from_llm_id,c.fallback_reason,
           t.label AS task_label,t.status AS task_status,
           CASE WHEN a.id IS NOT NULL THEN concat(a.first_name,' ',a.last_name) END AS agent_name,
           a.code AS agent_code,pd.label AS process_label,c.provider_name,c.provider_code,
           c.requested_model,c.effective_model,c.reasoning_effort,c.status,c.stream,
           c.request_messages,c.prompt,c.system_prompt,c.response_text,c.reasoning,c.tool_calls,
           coalesce(c.raw_response,'') AS raw_response,
           c.finish_reason,c.usage,c.input_tokens,c.output_tokens,c.total_tokens,c.cache_read_tokens,
           c.cache_write_tokens,c.reasoning_tokens,c.cost,coalesce(c.inference_cost,0) AS inference_cost,
           c.cost_estimated,coalesce(c.is_subscription,false) AS is_subscription,c.upstream_request_id,c.error,
           to_char(c.started_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS started_at,
           to_char(c.first_token_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS first_token_at,
           to_char(c.completed_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS completed_at,
           c.duration,
           to_char(c.created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS created_at,
           to_char(c.updated_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS updated_at
) projected
"#;

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn trim(value: &str) -> &str {
    value.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

fn contains_image(value: &Value) -> bool {
    match value {
        Value::Array(values) => values.iter().any(contains_image),
        Value::Object(object) => {
            matches!(text(&value["type"]), "image" | "image_url" | "input_image")
                || object.values().any(contains_image)
        }
        _ => false,
    }
}

fn call_type(messages: &Value, system: &str) -> &'static str {
    if contains_image(messages) {
        return "vision";
    }
    let system = system.to_lowercase();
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
    .find_map(|(marker, kind)| system.contains(marker).then_some(kind))
    .unwrap_or("chat")
}

fn infer_purpose(messages: &Value, system: &str) -> Option<&'static str> {
    let system = system.to_lowercase();
    for (marker, purpose) in [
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
    ] {
        if system.contains(marker) {
            return Some(purpose);
        }
    }
    let messages = messages
        .as_array()
        .into_iter()
        .flatten()
        .filter(|message| message.is_object())
        .map(|message| content(&message["content"]))
        .collect::<Vec<_>>()
        .join("\n");
    let combined = format!("{system}\n{}", messages.to_lowercase());
    if combined.contains("reuse stage:") && combined.contains("topic_id") {
        Some("dream.topic_reuse")
    } else if combined.contains("creation stage:") && combined.contains("topic") {
        Some("dream.topic_creation")
    } else {
        None
    }
}

fn clean_tool(raw: &Value) -> Option<Value> {
    let mut tool = raw.as_object()?.clone();
    if tool.get("name").and_then(Value::as_str) == Some("tool_call")
        && let Value::Object(wrapper) = arguments(tool.get("arguments"))
        && let Some(name) = wrapper.get("name").filter(|name| truthy(name))
        && let name = string_value(name)
        && let name = trim(&name)
        && !name.is_empty()
    {
        let mut name = name;
        while let Some(underlying) = name.strip_prefix("mcp__galaris__") {
            name = underlying;
        }
        let args = arguments(wrapper.get("arguments"));
        tool.insert("name".into(), json!(name));
        tool.insert(
            "arguments".into(),
            if args.is_object() {
                args
            } else {
                json!({"value":args})
            },
        );
    }
    let args = tool
        .remove("arguments")
        .and_then(|args| match args {
            Value::Object(fields) => Some(fields),
            _ => None,
        })
        .unwrap_or_default();
    if let Some(result) = tool.get_mut("result") {
        let plain = content(result);
        let plain = trim(&plain);
        if plain.is_empty() && args.is_empty() {
            return None;
        }
        *result = json!(plain);
    }
    tool.insert("arguments".into(), Value::Object(args));
    Some(Value::Object(tool))
}

fn arguments(raw: Option<&Value>) -> Value {
    match raw {
        None | Some(Value::Null) => Value::Object(Map::new()),
        Some(Value::String(raw)) => {
            serde_json::from_str(raw).unwrap_or_else(|_| json!({"_raw":raw}))
        }
        Some(other) => other.clone(),
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Number(v) => v.as_f64() != Some(0.0),
        Value::String(v) => !v.is_empty(),
        Value::Array(v) => !v.is_empty(),
        Value::Object(v) => !v.is_empty(),
    }
}

fn content(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| match part {
                Value::Null => None,
                Value::Object(_) => ["text", "content"]
                    .into_iter()
                    .find_map(|field| truthy(&part[field]).then(|| string_value(&part[field]))),
                other => Some(string_value(other)),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        scalar => string_value(scalar),
    }
}

fn string_value(value: &Value) -> String {
    value
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| repr(value))
}

// Historical JSON tool results also allowed structured Python text values.
// JSONB emits object keys by length then bytes, the order the old reader saw.
fn repr(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(value) => (if *value { "True" } else { "False" }).into(),
        Value::Number(_) => value.to_string(),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(repr).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(fields) => {
            let mut keys: Vec<_> = fields.keys().collect();
            keys.sort_unstable_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
            let content = keys
                .into_iter()
                .map(|key| format!("{}: {}", quoted(key), repr(&fields[key])))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{{{content}}}")
        }
        Value::String(s) => quoted(s),
    }
}

fn quoted(value: &str) -> String {
    let quote = if value.contains('\'') && !value.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(quote);
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\n' => out.push_str("\\n"),
            ch if ch == quote => {
                out.push('\\');
                out.push(ch);
            }
            ch if ch.is_control() || (ch.is_whitespace() && ch != ' ') => {
                let cp = ch as u32;
                if cp <= 0xff {
                    out.push_str(&format!("\\x{cp:02x}"));
                } else {
                    out.push_str(&format!("\\u{cp:04x}"));
                }
            }
            ch => out.push(ch),
        }
    }
    out.push(quote);
    out
}
