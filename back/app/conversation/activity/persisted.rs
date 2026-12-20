//! Coexistence reads the Python execution result. Only the terminal answer and
//! public tool fields may leave this module, never the prompt or raw narration.
use std::sync::LazyLock;

use regex::Regex;

use super::*;

pub(super) async fn rounds(
    db: &mut Tx<'_>,
    room: Uuid,
    offset: i64,
    limit: i64,
) -> Result<Vec<Round>, sqlx::Error> {
    // Control is still applied by Python. Preserve available_round_actions,
    // including the special contact-authorization stop before delivery checks.
    sqlx::query_as(&format!(
        "SELECT {ROUND_COLUMNS}, 'pause'=ANY(actions) AS can_pause,
                'resume'=ANY(actions) AS can_resume, 'stop'=ANY(actions) AS can_stop,
                'respond'=ANY(actions) AS can_respond, 'restart'=ANY(actions) AS can_restart
         FROM public.conversation_rounds r CROSS JOIN (SELECT $4::text AS pattern) redaction
         CROSS JOIN LATERAL (SELECT CASE
           WHEN r.contact_authorization_pending AND r.status='PAUSED' THEN ARRAY['stop']
           WHEN r.contact_authorization_pending AND r.status='CANCELLED' THEN ARRAY[]::text[]
           WHEN r.voice_session_id IS NOT NULL OR r.delivery_state IN ('SENDING','UNKNOWN','DELIVERED')
               OR r.control_action='stop' THEN ARRAY[]::text[]
           WHEN r.control_action IN ('pause','respond') THEN ARRAY['stop']
           WHEN r.status IN ('FROZEN','CLAIMED','RUNNING','WAITING_APPROVAL')
               THEN CASE WHEN r.response_only THEN ARRAY['pause','stop'] ELSE ARRAY['pause','stop','respond'] END
           WHEN r.status='PAUSED' THEN ARRAY['resume','stop','respond']
           WHEN r.status='CANCELLED' AND r.resolved_by_round_id IS NULL THEN ARRAY['restart']
           ELSE ARRAY[]::text[] END AS actions) controls
         WHERE r.room_id=$1 ORDER BY r.created_at DESC,r.id DESC OFFSET $2 LIMIT $3"
    )).bind(room).bind(offset).bind(limit).bind(INLINE_SECRET).fetch_all(&mut **db).await
}

static INLINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("(?i){INLINE_SECRET}")).unwrap());
static SENSITIVE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)authorization|cookie|credential|password|passwd|secret|private[_-]?key|api[_-]?key|access[_-]?token|refresh[_-]?token|bearer").unwrap()
});

fn text(value: &str, limit: usize) -> String {
    INLINE
        .replace_all(value, "${1}${2}[redacted]")
        .chars()
        .take(limit)
        .collect()
}

fn projected(value: &Value, depth: usize) -> Value {
    if depth >= 4 {
        return json!("…");
    }
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .take(50)
                .map(|(key, value)| {
                    let child = if SENSITIVE.is_match(key) {
                        json!("[redacted]")
                    } else {
                        projected(value, depth + 1)
                    };
                    (key.chars().take(200).collect(), child)
                })
                .collect(),
        ),
        Value::Array(values) => Value::Array(
            values
                .iter()
                .take(50)
                .map(|v| projected(v, depth + 1))
                .collect(),
        ),
        Value::String(s) => Value::String(text(s, 4_000)),
        value => value.clone(),
    }
}

fn mapping(value: &Value) -> Value {
    if value.is_object() {
        projected(value, 0)
    } else {
        json!({})
    }
}

#[derive(FromRow)]
struct Trace {
    #[sqlx(flatten)]
    round: Round,
    execution_result: Option<Value>,
    last_error: Option<String>,
}

pub(super) async fn detail(
    db: &mut Tx<'_>,
    room: Uuid,
    id: Uuid,
) -> Result<Option<Detail>, sqlx::Error> {
    let Some(trace) = sqlx::query_as::<_, Trace>(&format!(
        "SELECT {ROUND_COLUMNS},false AS can_stop,false AS can_pause,false AS can_resume,
                r.execution_result,r.last_error
         FROM public.conversation_rounds r CROSS JOIN (SELECT $3::text AS pattern) redaction
         WHERE r.room_id=$1 AND r.id=$2"
    ))
    .bind(room)
    .bind(id)
    .bind(INLINE_SECRET)
    .fetch_optional(&mut **db)
    .await?
    else {
        return Ok(None);
    };
    let row = trace.round;
    let mut execution = trace.execution_result.unwrap_or_default();
    super::super::execution::projection::hydrate(db, id, &mut execution).await?;
    let result = text(
        execution["result"].as_str().unwrap_or_default(),
        DETAIL_LIMIT as usize,
    );
    let success = execution["success"] != false;
    let mut interactions = Vec::new();
    if let Some(messages) = execution["messages"].as_array() {
        for (sequence, message) in messages.iter().take(500).enumerate() {
            if message["type"] != "tool" {
                continue;
            }
            let tool_name = message["tool_name"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|s| text(s, 200));
            let thinking = tool_name.as_deref() == Some("thinking");
            interactions.push(Interaction {
                sequence,
                kind: if thinking { "thinking" } else { "tool_call" },
                content: text(message["content"].as_str().unwrap_or_default(), 40_000),
                tool_name,
                arguments: if thinking {
                    json!({})
                } else {
                    mapping(&message["tool_arguments"])
                },
                result: if thinking {
                    json!({})
                } else {
                    mapping(&message["tool_result"])
                },
                success: message["success"] != false,
                execution_time: number(message.get("execution_time")),
                cost: number(message.get("cost")),
            });
        }
    }
    if !result.trim().is_empty() {
        let mut answer = interaction(
            "ai_message",
            result.trim().chars().take(40_000).collect(),
            success,
        );
        answer.sequence = interactions.len();
        interactions.push(answer);
    }
    let error = execution["metadata"]["error"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(trace.last_error.as_deref())
        .filter(|s| !s.is_empty());
    if let Some(error) = error {
        let mut failure = interaction("error", text(error, 10_000), false);
        failure.sequence = interactions.len();
        interactions.push(failure);
    }
    Ok(Some(Detail {
        id,
        success: success
            && !matches!(
                row.status.as_str(),
                "FAILED" | "ERROR_RESOLVED" | "CANCELLED"
            ),
        status: row.status,
        result,
        interactions,
        execution_time: number(row.execution_time.as_ref()),
        cost: number(row.cost.as_ref()),
        tools_used: row.tools_used,
        created_at: row.created_at,
        finished_at: row.finished_at,
    }))
}
