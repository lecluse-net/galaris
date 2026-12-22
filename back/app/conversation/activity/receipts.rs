//! Public steps for an already authorized native Chat round. Only the tool
//! journal's settled operation IDs, names and outcomes leave the reader.
//! Provider proposals and the sealed arguments and outputs stay private.
use super::{
    AIMessage, AIResult, INLINE_SECRET, NATIVE_TEXT_WORKER, StreamMode, Uuid, Value, json,
};
use crate::app::harness::contracts::MessageType;
use sqlx::PgConnection;

async fn settled(
    db: &mut PgConnection,
    rounds: &[Uuid],
    limit: i64,
) -> Result<Vec<(Uuid, Uuid, String, bool)>, sqlx::Error> {
    sqlx::query_as(
        r"SELECT source.round_id, data.operation, data.name, data.success
          FROM unnest($1::uuid[]) source(round_id)
          CROSS JOIN LATERAL (
          SELECT (tool->>'id')::uuid AS operation,
                 left(regexp_replace(left(tool->>'name',400), $3, '\1\2[redacted]', 'gi'),200) AS name,
                 tool->>'status'='completed' AS success,
                 a.attempt_number, ia.number, c.started_at, c.id, position
          FROM public.llm_calls c
          JOIN public.llm_inference_attempts ia ON ia.id=c.inference_attempt_id
          JOIN public.llm_inferences i ON i.id=ia.inference_id
          JOIN public.conversation_round_attempts a ON a.id=i.id AND a.round_id=source.round_id AND a.worker_id=$2
          CROSS JOIN LATERAL jsonb_array_elements(CASE WHEN jsonb_typeof(c.tool_calls)='array'
              THEN c.tool_calls ELSE '[]'::jsonb END) WITH ORDINALITY AS batch(tool, position)
          WHERE c.conversation_round_id=source.round_id AND c.agent_run_id=source.round_id AND c.purpose='conversation.text'
            AND c.work_id IS NULL AND c.deep_session_id IS NULL AND c.deleted_at IS NULL
            AND i.authority->>'source_kind'='conversation'
            AND i.authority#>>'{origin_claim,round_id}'=source.round_id::text
            AND i.authority#>>'{origin_claim,agent_id}'=c.agent_id::text
            AND tool->>'type'='function' AND tool->>'status' IN ('completed','rejected')
            AND pg_input_is_valid(tool->>'id','uuid')
            AND jsonb_typeof(tool->'name')='string' AND btrim(tool->>'name')<>''
          ORDER BY a.attempt_number, ia.number, c.started_at, c.id, position LIMIT $4
          ) data
          ORDER BY source.round_id, data.attempt_number, data.number, data.started_at, data.id, data.position",
    )
    .bind(rounds)
    .bind(NATIVE_TEXT_WORKER)
    .bind(INLINE_SECRET)
    .bind(limit)
    .fetch_all(db)
    .await
}

// A failed final answer has no tool summary. A retry can also omit tools
// settled by an earlier attempt. Read the affected history in one bounded
// query, excluding the live round and ordinary successful turns.
pub(super) async fn include_history(
    db: &mut PgConnection,
    items: &mut [super::Activity],
    live: Option<Uuid>,
) -> Result<(), sqlx::Error> {
    let mut missing: std::collections::HashMap<_, _> = items
        .iter_mut()
        .filter(|item| {
            Some(item.id) != live
                && item.attempt > 0
                && (item.status != "SUCCEEDED" || item.attempt > 1)
        })
        .map(|item| (item.id, &mut item.tools_used))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let ids: Vec<_> = missing.keys().copied().collect();
    for (round, _, name, _) in settled(db, &ids, 100).await? {
        if let Some(names) = missing.get_mut(&round)
            && names.len() < 100
            && !names.contains(&name)
        {
            names.push(name);
        }
    }
    Ok(())
}

pub(super) async fn read(
    db: &mut PgConnection,
    round: Uuid,
    limit: i64,
) -> Result<Vec<AIMessage>, sqlx::Error> {
    let calls = settled(db, &[round], limit).await?;
    Ok(calls
        .into_iter()
        .map(|(_, id, name, success)| AIMessage {
            message_type: MessageType::Tool,
            tool_name: Some(name),
            tool_call_external_id: Some(id.to_string()),
            success,
            stream_mode: StreamMode::Snapshot,
            stream_complete: Some(true),
            ..AIMessage::text(String::new(), format!("tool:{id}"))
        })
        .collect())
}

pub(super) fn include_names(names: &mut Vec<String>, steps: &[AIMessage]) {
    for name in steps.iter().filter_map(|m| m.tool_name.as_ref()) {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
}

/// Keep this display projection separate from the signed result used for
/// delivery and recovery. Older file-backed answers only contain final text.
pub(in crate::app::conversation) async fn attach(
    db: &mut PgConnection,
    round: Uuid,
    result: &mut Value,
) -> Result<(), sqlx::Error> {
    let steps = read(db, round, 1000).await?;
    if steps.is_empty() {
        return Ok(());
    }
    if result.is_null() {
        *result = json!(AIResult::from_prompts(String::new(), String::new()));
    }
    let mut names: Vec<String> =
        serde_json::from_value(result["tools_used"].clone()).unwrap_or_default();
    include_names(&mut names, &steps);
    result["tools_used"] = json!(names);
    let mut messages = match result["messages"].take() {
        Value::Array(messages) => messages,
        _ => Vec::new(),
    };
    let mut seen: std::collections::HashSet<_> = messages
        .iter()
        .filter(|message| message["type"] == "tool")
        .filter_map(|message| message["tool_call_external_id"].as_str())
        .collect();
    let mut all: Vec<_> = steps
        .iter()
        .filter(|step| {
            step.tool_call_external_id
                .as_deref()
                .is_some_and(|id| seen.insert(id))
        })
        .map(|step| json!(step))
        .collect();
    all.append(&mut messages);
    result["messages"] = Value::Array(all);
    Ok(())
}
