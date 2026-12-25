//! Committed response content is shared by the call receipt and the attempt.
//! Only the enclosing transaction binds a digest to a producer.
use super::super::{files, hydrate_input, stream};
use super::{AIMessage, PgConnection, StoreError, Uuid, Value, json};
use crate::app::harness::contracts::StreamMode;

pub(crate) async fn freeze_content(run: Uuid, result: &mut Value) -> Result<(), StoreError> {
    if result["result"].as_str().is_none_or(str::is_empty) && result["structured_output"].is_null()
    {
        return Ok(());
    }
    let text = result["result"].take();
    let structured = result["structured_output"].take();
    let mut body = json!({});
    body["result"] = text;
    body["structured_output"] = structured;
    result["content_ref"] = files::write_blob(run, &body).await?;
    // A buffered answer often repeats the exact final block in messages.
    // Keep its position and attributes, without serializing the answer twice.
    if body["result"].as_str().is_some_and(|s| !s.is_empty())
        && let Some(index) = result["messages"].as_array().and_then(|messages| {
            messages
                .iter()
                .position(|m| m["type"] == "text" && m["content"] == body["result"])
        })
    {
        result["messages"][index]["content"] = Value::Null;
        result["content_message"] = json!(index);
    }
    Ok(())
}

pub(crate) async fn read_content(run: Uuid, result: &mut Value) -> Result<(), StoreError> {
    let Some(reference) = result.get("content_ref") else {
        return Ok(());
    };
    let mut body = files::read_blob(run, reference).await?;
    if !body["result"].is_string() || body.get("structured_output").is_none() {
        return Err(StoreError::storage());
    }
    let object = result.as_object_mut().ok_or_else(StoreError::storage)?;
    object.remove("content_ref");
    if let Some(position) = object.remove("content_message") {
        let index = position
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(StoreError::storage)?;
        let block = object
            .get_mut("messages")
            .and_then(|items| items.get_mut(index))
            .filter(|item| item["type"] == "text" && item["content"].is_null())
            .ok_or_else(StoreError::storage)?;
        block["content"] = body["result"].clone();
    }
    result["result"] = body["result"].take();
    result["structured_output"] = body["structured_output"].take();
    Ok(())
}

/// Keep only accounting and the fields read by retry and decision admission.
/// Raw provider frames, tool arguments, reasoning and prompts are never public.
pub(super) fn receipt(mut result: Value) -> Value {
    let mut metadata = json!({});
    for key in [
        "llm_call_id",
        "retry_kind",
        "finish_reason",
        "decision_fallback_reason",
        "profile_fallback_reason",
        "provider_error_code",
        "error_code",
    ] {
        if let Some(value) = result["metadata"][key].as_str() {
            metadata[key] = json!(value.chars().take(256).collect::<String>());
        }
    }
    if let Some(status @ 100..=599) = result["metadata"]["provider_http_status"].as_u64() {
        metadata["provider_http_status"] = json!(status);
    }
    let mut projected = json!({
        "success": result["success"], "usage": result["usage"],
        "cost": result["cost"], "execution_time": result["execution_time"],
        "metadata": metadata, "messages": [], "tools_used": [],
        "prompt": "", "system_prompt": ""
    });
    projected["result"] = result["result"].take();
    projected["structured_output"] = result["structured_output"].take();
    projected
}

pub(super) async fn compact_result(run: Uuid, result: Value) -> Result<Value, StoreError> {
    let mut projected = receipt(result);
    freeze_content(run, &mut projected).await?;
    Ok(projected)
}

#[derive(sqlx::FromRow)]
#[cfg(test)]
pub(crate) struct PhysicalResult {
    run: Uuid,
    call: Uuid,
    model: Option<i32>,
    result: Value,
}

#[cfg(test)]
impl PhysicalResult {
    /// Hydrate one committed receipt at a time after releasing the DB connection.
    pub(crate) async fn read(mut self) -> Result<(Uuid, Option<i32>, Value), StoreError> {
        read_content(self.run, &mut self.result).await?;
        Ok((self.call, self.model, receipt(self.result)))
    }
}

/// Caller has already authorized the execution. A physical ID alone cannot
/// select another run's content or an uncommitted file.
#[cfg(test)]
pub(crate) async fn physical_results(
    db: &mut PgConnection,
    run: Uuid,
    calls: &[Uuid],
) -> Result<Vec<PhysicalResult>, StoreError> {
    if calls.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query_as::<_, PhysicalResult>(
        "SELECT e.inference_id AS run,c.id AS call,c.llm_id AS model,e.payload->'result' AS result
         FROM unnest($1::uuid[]) WITH ORDINALITY AS requested(id,ordinal)
         JOIN llm_calls c ON c.id=requested.id
         JOIN llm_inference_attempts a ON a.id=c.inference_attempt_id
         JOIN llm_call_events e ON e.call_id=c.id AND e.inference_id=$2
         WHERE a.inference_id=$2 AND c.status<>'running' AND e.payload->>'kind'='result'
         ORDER BY requested.ordinal",
    )
    .bind(calls)
    .bind(run)
    .fetch_all(db)
    .await?;
    if rows.len() != calls.len()
        || rows.iter().zip(calls).any(|(row, call)| {
            row.call != *call
                || row.result["metadata"]["llm_call_id"] != json!(call)
                || !row.result["success"].is_boolean()
        })
    {
        return Err(StoreError::storage());
    }
    Ok(rows)
}

/// Only used after the caller has checked its live supervision or capture
/// scope. The SQL rows carry references, never the materialized content.
pub(crate) async fn hydrate_trace(
    db: &mut PgConnection,
    call: Uuid,
) -> Result<Option<Value>, sqlx::Error> {
    Ok(hydrate_traces(db, &[call]).await?.remove(&call))
}

#[derive(sqlx::FromRow)]
pub(crate) struct Trace {
    call: Uuid,
    run: Uuid,
    input: Value,
    request: Value,
    terminal: Option<Value>,
    closed: bool,
}

/// Only pass a bounded page of physical calls selected by the caller's live
/// grant. Resolve the committed references together, without reading files.
pub(crate) async fn trace_references(
    db: &mut PgConnection,
    calls: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, Trace>, sqlx::Error> {
    if calls.is_empty() {
        return Ok(Default::default());
    }
    let rows = sqlx::query_as::<_, Trace>(
        "SELECT c.id AS call,i.id AS run,i.request AS input,r.payload->'request' AS request,
                    t.payload->'result' AS terminal,c.status<>'running' AS closed
             FROM llm_calls c
             JOIN llm_call_events r ON r.call_id=c.id AND r.sequence=1
             JOIN llm_inference_attempts a ON a.id=coalesce(c.inference_attempt_id,
                CASE WHEN pg_input_is_valid(r.payload#>>'{request,gateway_attempt}', 'uuid')
                     THEN (r.payload#>>'{request,gateway_attempt}')::uuid END)
             JOIN llm_inferences i ON i.id=a.inference_id
             LEFT JOIN llm_call_events t ON t.call_id=c.id AND t.inference_id IS NOT DISTINCT FROM r.inference_id
                 AND t.payload->>'kind'='result'
             WHERE c.id=ANY($1) AND i.request ? 'run_file' AND c.deleted_at IS NULL
               AND ((c.inference_attempt_id=a.id AND r.inference_id=i.id) OR
                    (c.inference_attempt_id IS NULL AND r.inference_id IS NULL
                     AND i.authority->'manual_driver'='true'::jsonb
                     AND i.request->>'run_id'=c.agent_run_id::text
                     AND i.request->>'agent_id'=c.agent_id::text
                     AND i.request->>'llm_id'=c.llm_id::text
                     AND i.request->>'purpose'=c.purpose
                     AND i.requester_user_id IS NOT DISTINCT FROM c.requester_user_id
                     AND r.payload#>>'{producer,parent,attempt_id}'=a.id::text
                     AND r.payload#>>'{producer,parent,call_id}'=c.agent_run_id::text))
               AND c.usage->>'trace_retention' IS DISTINCT FROM 'expired'
             UNION ALL
             SELECT c.id,c.id,'null'::jsonb,r.payload->'request',t.payload->'result',c.status<>'running'
             FROM llm_calls c
             JOIN llm_call_events r ON r.call_id=c.id AND r.sequence=1 AND r.inference_id IS NULL
             LEFT JOIN llm_call_events t ON t.call_id=c.id AND t.inference_id IS NULL
                 AND t.payload->>'kind'='result'
             WHERE c.id=ANY($1) AND c.inference_attempt_id IS NULL AND c.media_generation_id IS NULL
               AND r.payload#>>'{producer,call_id}'=c.id::text AND c.deleted_at IS NULL
               AND ((c.purpose='image.generation' AND r.payload#>>'{request,media_trace}'='portrait')
                    OR (c.purpose='audio.transcription' AND c.agent_id IS NULL
                       AND r.payload#>>'{request,media_trace}'='dictation'))
               AND c.usage->>'trace_retention' IS DISTINCT FROM 'expired'",
    )
    .bind(calls)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|row| (row.call, row)).collect())
}

/// Existing supervision clients expand a bounded page in place. Read one
/// run at a time without retaining private request fields or queueing one
/// disk job per row.
pub(crate) async fn hydrate_traces(
    db: &mut PgConnection,
    calls: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, Value>, sqlx::Error> {
    let rows = trace_references(db, calls).await?;
    let mut output = std::collections::HashMap::new();
    let mut remaining = 128_usize * 1024 * 1024;
    for (id, row) in rows {
        let trace = detail(row, calls.len() == 1).await?;
        let text = ["prompt", "system_prompt", "response_text"]
            .iter()
            .filter_map(|&key| trace[key].as_str())
            .map(str::len)
            .sum::<usize>();
        let history = trace["request_messages"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|message| message["content"].as_str())
            .map(str::len)
            .sum::<usize>();
        remaining = remaining
            .checked_sub(text + history)
            .ok_or_else(|| sqlx::Error::Protocol("Call page exceeds the content limit".into()))?;
        output.insert(id, trace);
    }
    Ok(output)
}

fn unavailable() -> sqlx::Error {
    sqlx::Error::Protocol("Call content is unavailable".into())
}

impl Trace {
    fn verify(&self) -> Result<(), sqlx::Error> {
        if self.request["run_file"] != self.input["run_file"]
            || self.closed != self.terminal.is_some()
        {
            return Err(unavailable());
        }
        Ok(())
    }

    fn alternate(&self) -> Result<Option<&Value>, sqlx::Error> {
        self.verify()?;
        let alternate = self.request.get("alternate_ref");
        if alternate.is_none() && self.request.get("gateway_attempt").is_some() {
            return Err(unavailable());
        }
        Ok(alternate)
    }

    pub(crate) async fn prompt_bytes(&self) -> Result<u64, sqlx::Error> {
        let alternate = self.alternate()?;
        files::trace_size(
            self.run,
            alternate.is_none().then_some(&self.input),
            &[alternate, self.request.get("system_ref")],
        )
        .await
        .map_err(|_| unavailable())
    }

    async fn input(&self) -> Result<Value, sqlx::Error> {
        let mut input = match self.alternate()? {
            Some(reference) => files::read_blob(self.run, reference).await,
            None => hydrate_input(self.run, self.input.clone()).await,
        }
        .map_err(|_| unavailable())?;
        if !input.is_object() {
            return Err(unavailable());
        }
        if let Some(system) = self.request.get("system_ref") {
            input["system_prompt"] = files::read_blob(self.run, system)
                .await
                .map_err(|_| unavailable())?;
        }
        Ok(input)
    }

    /// Picker search needs the actual prompts, including provider overrides.
    /// Drop history before opening the response of a matching candidate.
    pub(crate) async fn prompts(&self) -> Result<(String, String), sqlx::Error> {
        let mut input = self.input().await?;
        match (input["prompt"].take(), input["system_prompt"].take()) {
            (Value::String(prompt), Value::String(system)) => Ok((prompt, system)),
            _ => Err(unavailable()),
        }
    }

    fn verify_result(&self) -> Result<(), sqlx::Error> {
        self.verify()?;
        if self.terminal.as_ref().is_some_and(|result| {
            !result["success"].is_boolean() || result["metadata"]["llm_call_id"] != json!(self.call)
        }) {
            return Err(unavailable());
        }
        Ok(())
    }

    pub(crate) async fn result_bytes(&self) -> Result<u64, sqlx::Error> {
        self.verify_result()?;
        let content = self.terminal.as_ref().and_then(|r| r.get("content_ref"));
        files::trace_size(self.run, None, &[content]).await.map_err(|_| unavailable())
    }

    pub(crate) async fn result(mut self) -> Result<Option<Value>, sqlx::Error> {
        self.verify_result()?;
        if let Some(result) = self.terminal.as_mut() {
            read_content(self.run, result).await.map_err(|_| unavailable())?;
        }
        Ok(self.terminal)
    }
}

async fn detail(row: Trace, structured: bool) -> Result<Value, sqlx::Error> {
    // Detached calls never select their storage directory via a JSON field.
    // Only the already authorized physical call can name its media payload.
    if row.input.is_null() && row.run == row.call {
        row.verify()?;
        let Trace { call, request, terminal, .. } = row;
        let mut trace = json!({"prompt":"","system_prompt":"","request_messages":[],"response_text":""});
        if request["media_trace"] == "portrait" {
            let prompt = files::read_blob(call, &request["prompt_ref"]).await.map_err(|_| unavailable())?;
            if !prompt.is_string() {
                return Err(unavailable());
            }
            trace["request_messages"] = json!([{"role":"user","content":prompt}]);
            trace["prompt"] = prompt;
        }
        if let Some(result) = terminal.as_ref().filter(|r| r["success"] == true) {
            if result["metadata"]["llm_call_id"] != json!(call) {
                return Err(unavailable());
            }
            let answer = match request["media_trace"].as_str() {
                Some("dictation") => files::read_blob(call, &result["metadata"]["transcription_ref"])
                    .await
                    .map_err(|_| unavailable())?,
                Some("portrait") => result["result"].clone(),
                _ => return Err(unavailable()),
            };
            if !answer.is_string() {
                return Err(unavailable());
            }
            trace["response_text"] = answer;
        }
        return Ok(trace);
    }
    let mut input = row.input().await?;
    let mut trace = json!({"response_text":""});
    trace["prompt"] = input["prompt"].take();
    trace["system_prompt"] = input["system_prompt"].take();
    let mut history = input["history"].take();
    trace["request_messages"] = if let Some(messages) = history.as_array_mut() {
        // A provider correction and its feedback are not conversation turns.
        messages.retain(|message| matches!(message["role"].as_str(), Some("user" | "assistant")));
        history
    } else {
        json!([])
    };
    if let Some(mut result) = row.result().await? {
        trace["response_text"] = result["result"].take();
        if structured && result["success"] == true {
            trace["structured_output"] = result["structured_output"].take();
        }
    }
    Ok(trace)
}

/// A durable page may span several physical calls. Apply only selected
/// producers, keeping replacements and suffixes in one block per stream.
pub(super) async fn partial_messages(
    run: Uuid,
    attempt: Uuid,
    include: impl Fn(Uuid) -> bool,
) -> Result<Vec<Value>, StoreError> {
    let end = stream::highwater(run, attempt).await?;
    partial_through(run, attempt, end, include).await
}

pub(super) async fn partial_through(
    run: Uuid,
    attempt: Uuid,
    end: u64,
    include: impl Fn(Uuid) -> bool,
) -> Result<Vec<Value>, StoreError> {
    let mut blocks = Vec::<AIMessage>::new();
    let mut positions = std::collections::BTreeMap::new();
    let mut after = 0;
    while after < end {
        let page = stream::read(run, attempt, after).await?;
        if page.is_empty() {
            return Err(StoreError::storage());
        }
        for frame in page {
            if frame.sequence > end {
                break;
            }
            if frame.sequence != after + 1 {
                return Err(StoreError::storage());
            }
            after = frame.sequence;
            if !include(frame.call) {
                continue;
            }
            let mut message = frame.message;
            let key = (frame.call, message.stream_id.clone());
            let position = *positions.entry(key).or_insert(blocks.len());
            if let Some(previous) = blocks.get_mut(position) {
                match message.stream_mode {
                    StreamMode::Delta => {
                        previous.content.push_str(&message.content);
                        previous.stream_complete = message.stream_complete;
                    }
                    StreamMode::Snapshot => *previous = message,
                }
            } else {
                message.stream_mode = StreamMode::Snapshot;
                blocks.push(message);
            }
        }
    }
    Ok(blocks.into_iter().map(|message| json!(message)).collect())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn compact_receipts_share_only_the_run_bound_response() {
        let run = Uuid::new_v4();
        let text = "answer".repeat(12_000);
        let original = json!({
            "success": true, "prompt": "private", "system_prompt": "private",
            "result": text, "structured_output": {"field":"value"},
            "messages": [
                AIMessage::thinking("private".into(), "internal"),
                AIMessage::text(text.clone(), "answer")
            ],
            "metadata": {"sdk_messages": "private", "error":"private", "finish_reason":"stop"},
            "cost": 1.0, "execution_time": 0.1, "tools_used": ["private"],
            "usage": {"output_tokens": 123}
        });
        let mut physical = compact_result(run, original.clone()).await.unwrap();
        let mut logical = original.clone();
        freeze_content(run, &mut logical).await.unwrap();
        assert_eq!(logical["content_ref"], physical["content_ref"]);
        assert!(logical.to_string().len() < 2048);
        assert!(physical.to_string().len() < 1024);
        assert!(!physical.to_string().contains("private"));
        assert_eq!(physical["metadata"], json!({"finish_reason":"stop"}));
        assert_eq!(physical["usage"]["output_tokens"], 123);
        assert!(read_content(Uuid::new_v4(), &mut physical).await.is_err());
        read_content(run, &mut physical).await.unwrap();
        assert_eq!(physical["result"], original["result"]);
        assert_eq!(physical["structured_output"], original["structured_output"]);
        read_content(run, &mut logical).await.unwrap();
        assert_eq!(logical, original);
        files::cleanup_test_run(run);
    }

    #[tokio::test]
    async fn interrupted_receipt_respects_producers_replacements_and_page_boundaries() {
        let (run, attempt) = (Uuid::new_v4(), Uuid::new_v4());
        files::write_input(run, &json!({})).await.unwrap();
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let mut writer = stream::Writer::open(run, attempt, first).await.unwrap();
        writer
            .push(&AIMessage::text("discarded".into(), "id"))
            .await
            .unwrap();
        writer.flush().await.unwrap();
        drop(writer);
        let mut writer = stream::Writer::open(run, attempt, second).await.unwrap();
        writer
            .push(&AIMessage::text("replace".into(), "id"))
            .await
            .unwrap();
        writer.flush().await.unwrap();
        let accepted_stop = stream::highwater(run, attempt).await.unwrap();
        let mut replacement = AIMessage::text("new ".into(), "id");
        replacement.stream_mode = StreamMode::Snapshot;
        writer.push(&replacement).await.unwrap();
        let suffix = "é".repeat(160_000);
        writer
            .push(&AIMessage::text(suffix.clone(), "id"))
            .await
            .unwrap();
        writer.flush().await.unwrap();
        drop(writer);
        // A committed stop must exclude a replacement and suffix flushed
        // by a writer that had not observed the cancellation yet.
        let stopped = partial_through(run, attempt, accepted_stop, |id| id == second)
            .await
            .unwrap();
        assert_eq!(stopped.len(), 1);
        assert_eq!(stopped[0]["content"], "replace");
        let messages = partial_messages(run, attempt, |id| id == second)
            .await
            .unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["content"], format!("new {suffix}"));
        assert_eq!(messages[0]["stream_mode"], "snapshot");
        files::cleanup_test_run(run);
    }
}
