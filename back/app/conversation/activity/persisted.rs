//! Only the terminal answer and
//! public tool fields may leave this module, never the prompt or raw narration.
use crate::app::conversation::mcp_port::native::trace::{projected, text};

use super::*;

pub(super) async fn rounds(
    db: &mut Tx<'_>,
    room: Uuid,
    offset: i64,
    limit: i64,
) -> Result<Vec<Round>, sqlx::Error> {
    // A pending contact authorization allows stopping before delivery checks.
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {ROUND_COLUMNS}, 'pause'=ANY(actions) AS can_pause,
                'resume'=ANY(actions) AS can_resume, 'stop'=ANY(actions) AS can_stop,
                'respond'=ANY(actions) AS can_respond, ({HAS_INPUTS}) AS can_restart
         FROM public.conversation_rounds r CROSS JOIN (SELECT $4::text AS pattern) redaction
         CROSS JOIN LATERAL (SELECT CASE
           WHEN r.contact_authorization_pending AND r.status='PAUSED' THEN ARRAY['stop']
           WHEN r.contact_authorization_pending AND r.status='CANCELLED' THEN ARRAY[]::text[]
           WHEN r.voice_session_id IS NOT NULL OR r.delivery_state IN ('SENDING','UNKNOWN','DELIVERED')
               OR r.control_action='stop' THEN ARRAY[]::text[]
           WHEN r.control_action IN ('pause','respond') THEN ARRAY['stop']
           WHEN r.status IN ('FROZEN','CLAIMED','RUNNING','PREPARING','WAITING_APPROVAL')
               THEN CASE WHEN r.response_only THEN ARRAY['pause','stop'] ELSE ARRAY['pause','stop','respond'] END
           WHEN r.status='PAUSED' THEN ARRAY['resume','stop','respond']
           ELSE ARRAY[]::text[] END AS actions) controls
         WHERE r.room_id=$1 ORDER BY r.created_at DESC,r.id DESC OFFSET $2 LIMIT $3"
    ))).bind(room).bind(offset).bind(limit).bind(INLINE_SECRET).fetch_all(&mut **db).await
}

fn mapping(value: &Value) -> Value {
    if value.is_object() {
        projected(value)
    } else {
        json!({})
    }
}

#[derive(FromRow)]
struct Trace {
    #[sqlx(flatten)]
    round: Round,
    execution_result: Option<Value>,
    language: String,
    last_error: Option<String>,
}

pub(super) async fn detail(
    db: &mut Tx<'_>,
    room: Uuid,
    id: Uuid,
) -> Result<Option<Detail>, sqlx::Error> {
    let Some(trace) = sqlx::query_as::<_, Trace>(sqlx::AssertSqlSafe(format!(
        "SELECT {ROUND_COLUMNS},false AS can_stop,false AS can_pause,false AS can_resume,
                r.execution_result,r.language,r.last_error
         FROM public.conversation_rounds r CROSS JOIN (SELECT $3::text AS pattern) redaction
         WHERE r.room_id=$1 AND r.id=$2"
    )))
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
    );
    let success = execution["success"] != false;
    let mut interactions = Vec::new();
    if let Some(messages) = execution["messages"].as_array() {
        for (sequence, message) in messages.iter().enumerate() {
            if message["type"] != "tool" {
                continue;
            }
            let tool_name = message["tool_name"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(text);
            let thinking = tool_name.as_deref() == Some("thinking");
            interactions.push(Interaction {
                sequence,
                kind: if thinking { "thinking" } else { "tool_call" },
                content: text(message["content"].as_str().unwrap_or_default()),
                tool_name,
                tool_call_external_id: None,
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
            result.trim().to_owned(),
            success,
        );
        answer.sequence = interactions.len();
        interactions.push(answer);
    }
    let round_error = trace.last_error.as_deref()
        .filter(|stored| !stored.is_empty())
        .map(|stored| super::super::execution::round_error(&trace.language, &execution, stored));
    let detail = execution["metadata"]["error"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    // Keep localized diagnostics for classified errors. Legacy traces carry
    // the actual failure in metadata and only a fallback in last_error.
    let error = if execution["metadata"]["error_code"].is_string()
        || execution["metadata"]["problem_code"].is_string()
    {
        round_error.as_deref().or(detail)
    } else {
        detail.or(round_error.as_deref())
    };
    if let Some(error) = error {
        let mut failure = interaction("error", text(error), false);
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
