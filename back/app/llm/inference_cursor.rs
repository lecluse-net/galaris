//! Read committed message and provider-wire pages without loading the inference request.

use std::io::{BufRead, Write};

use galaris_database::{Row, Settings, query, query_scalar};
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::json;

use crate::legacy_task_completion;

#[derive(Deserialize)]
struct Start {
    database: Settings,
}

#[derive(Deserialize)]
struct Cursor {
    inference_id: String,
    attempt_id: Option<String>,
    after_sequence: i64,
    limit: i32,
    stream: Stream,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Stream {
    Message,
    Wire,
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
enum Projection {
    Snapshot { inference_id: String },
    Pending { exclude: Vec<String> },
    ReplayState { inference_id: String },
    Transcript { inference_id: String, attempt_id: String },
    LegacyTaskCompletion(legacy_task_completion::Owner),
}

// A missing provider operation and an existing but incomplete one grant
// different rights to a recovered slot. Do not fetch the inference body.
const REPLAY_STATE: &str = "
SELECT to_jsonb(coalesce((
    SELECT CASE WHEN status = 'completed' THEN 'completed' ELSE 'unavailable' END
      FROM public.llm_inferences WHERE id = $1::text::uuid
), 'unsubmitted')::text)::text";

// Keep request, lifecycle, cost and physical-call identities on one committed
// snapshot. Historic calls remain visible without loading traces or raw bodies.
const SNAPSHOT: &str = "
WITH attempts AS MATERIALIZED (
    SELECT id, number, status, started_at, completed_at, result
      FROM public.llm_inference_attempts WHERE inference_id = $1::text::uuid
), calls AS MATERIALIZED (
    SELECT call.inference_attempt_id AS attempt_id, sum(call.cost) AS cost,
           jsonb_agg(call.id ORDER BY call.started_at, call.id) AS ids
      FROM public.llm_calls call JOIN attempts a ON a.id = call.inference_attempt_id
     GROUP BY call.inference_attempt_id
)
SELECT jsonb_build_object(
    'id', i.id, 'replay_of_id', i.replay_of_id, 'request', i.request, 'status', i.status,
    'cost', coalesce((SELECT sum(cost) FROM calls), 0), 'revision', i.revision, 'deadline_at', i.deadline_at,
    'attempts', coalesce((
        SELECT jsonb_agg(jsonb_build_object(
            'id', a.id, 'number', a.number, 'status', a.status, 'started_at', a.started_at,
            'completed_at', a.completed_at, 'result', a.result, 'call_ids', coalesce(c.ids, '[]'::jsonb)
        ) ORDER BY a.number)
          FROM attempts a LEFT JOIN calls c ON c.attempt_id = a.id
    ), '[]'::jsonb)
)::text FROM public.llm_inferences i WHERE i.id = $1::text::uuid";

// Keep opaque parts and arguments as committed JSON. Historical text results
// lack a complete inline transcript, so recover the final request and its
// replies from that attempt's last physical call only.
const TRANSCRIPT: &str = "
WITH attempt AS MATERIALIZED (
    SELECT id, result->'metadata' AS metadata
      FROM public.llm_inference_attempts
     WHERE inference_id = $1::text::uuid AND id = $2::text::uuid
), last_call AS MATERIALIZED (
    SELECT call.id FROM public.llm_calls call JOIN attempt a ON a.id = call.inference_attempt_id
     ORDER BY call.started_at DESC, call.id DESC LIMIT 1
), last_request AS MATERIALIZED (
    SELECT event.sequence FROM public.llm_call_events event JOIN last_call call ON call.id = event.call_id
     WHERE event.payload->>'kind' = 'request' ORDER BY event.sequence DESC LIMIT 1
)
SELECT coalesce(
    metadata->'wire_messages',
    metadata->'sdk_messages',
    (
        SELECT jsonb_agg(message.value ORDER BY event.sequence, message.position)
          FROM public.llm_call_events event
          JOIN last_call call ON call.id = event.call_id
          CROSS JOIN LATERAL jsonb_array_elements(
              CASE event.payload->>'kind'
                   WHEN 'request' THEN event.payload #> '{request,sdk_messages}'
                   WHEN 'result' THEN event.payload->'sdk_response'
              END
          ) WITH ORDINALITY AS message(value, position)
         WHERE event.sequence >= coalesce((SELECT sequence FROM last_request), 0)
    ),
    '[]'::jsonb
)::text FROM attempt";

const PENDING: &str = "
WITH pending AS MATERIALIZED (
    SELECT id, request, requester_user_id, authority, created_at, deadline_at
      FROM public.llm_inferences WHERE status = 'queued'
       AND id NOT IN (SELECT value::uuid FROM jsonb_array_elements_text($1::text::jsonb))
     ORDER BY created_at, id LIMIT 20
)
SELECT coalesce(jsonb_agg(jsonb_build_object(
    'id', i.id, 'purpose', i.request->>'purpose', 'round_id', i.request->>'conversation_round_id',
    'task_id', i.request->>'task_id', 'run_id', i.request->>'agent_run_id',
    'process_run_id', i.request->>'process_run_id', 'agent_id', i.request->>'agent_id',
    'requester_user_id', i.requester_user_id, 'authority', i.authority, 'deadline_at', i.deadline_at,
    'provider_id', provider.id,
    'limit', CASE WHEN provider.id IS NULL THEN 0
                  ELSE coalesce(provider.max_concurrent_calls,
                        CASE WHEN provider.provider_type = 'ollama' OR provider.catalog_code IS NULL
                             THEN 1 ELSE 10 END)
             END
) ORDER BY i.created_at, i.id), '[]'::jsonb)::text
  FROM pending i LEFT JOIN public.llms llm ON llm.id = (i.request->>'llm_id')::integer AND llm.deleted_at IS NULL
  LEFT JOIN public.llm_providers provider ON provider.id = llm.llm_provider_id AND provider.deleted_at IS NULL";

impl Stream {
    fn kind(&self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::Wire => "wire",
        }
    }
}

// The status, page and optional attempt result share one PostgreSQL snapshot.
// Call membership is authoritative, also for historical/soft-deleted physical calls.
// A wire reader needs the result only once the available raw frames are drained.
const PAGE: &str = "
WITH attempt AS MATERIALIZED (
    SELECT id, status, final_sequence, result
      FROM public.llm_inference_attempts
     WHERE inference_id = $1::text::uuid
       AND ($2::text IS NULL OR id = $2::text::uuid)
     ORDER BY number DESC LIMIT 1
),
page AS MATERIALIZED (
    SELECT event.inference_sequence AS sequence, event.call_id::text AS call_id,
           (event.payload -> $5::text)::text AS payload, false AS terminal
      FROM attempt
      JOIN public.llm_calls AS call ON call.inference_attempt_id = attempt.id
      JOIN public.llm_call_events AS event ON event.call_id = call.id
     WHERE event.inference_sequence > $3::bigint AND event.payload->>'kind' = $5::text
     ORDER BY event.inference_sequence LIMIT $4::bigint
),
items AS (
    SELECT * FROM page
    UNION ALL
    SELECT coalesce(final_sequence, 0), NULL, result::text, true FROM attempt
     WHERE result IS NOT NULL
       AND (($5::text = 'message' AND final_sequence > $3::bigint
             AND (SELECT count(*) FROM page) < $4::bigint)
            OR ($5::text = 'wire' AND NOT EXISTS (SELECT 1 FROM page)))
)
SELECT attempt.id::text AS attempt_id, attempt.status, items.*
  FROM attempt LEFT JOIN items ON true
 ORDER BY items.terminal, items.sequence";

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let start: Start = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid inference reader configuration")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start the inference reader")?;
    let mut connection =
        match runtime.block_on(start.database.connect_read_only("galaris-inference-cursor")) {
            Ok(connection) => connection,
            Err(message) => {
                send(
                    output,
                    json!({"kind": "error", "code": "database", "message": message}),
                )?;
                return Ok(());
            }
        };
    send(output, json!({"kind": "ready"}))?;
    while !input
        .fill_buf()
        .map_err(|_| "could not read inference cursor input")?
        .is_empty()
    {
        let frame = receive(input)?;
        if frame.get("operation").is_some() {
            let projection: Projection =
                serde_json::from_value(frame).map_err(|_| "invalid inference projection")?;
            let snapshot: Result<Option<String>, _> = match projection {
                Projection::Snapshot { inference_id } => runtime.block_on(
                    query_scalar(SNAPSHOT)
                        .bind(inference_id)
                        .fetch_optional(&mut connection),
                ),
                Projection::Pending { exclude } => runtime.block_on(
                    query_scalar(PENDING)
                        .bind(json!(exclude).to_string())
                        .fetch_optional(&mut connection),
                ),
                Projection::ReplayState { inference_id } => runtime.block_on(
                    query_scalar(REPLAY_STATE)
                        .bind(inference_id)
                        .fetch_optional(&mut connection),
                ),
                Projection::Transcript {
                    inference_id,
                    attempt_id,
                } => runtime.block_on(
                    query_scalar(TRANSCRIPT)
                        .bind(inference_id)
                        .bind(attempt_id)
                        .fetch_optional(&mut connection),
                ),
                Projection::LegacyTaskCompletion(owner) => {
                    runtime.block_on(legacy_task_completion::read(&mut connection, owner))
                }
            };
            match snapshot {
                Ok(Some(payload)) => send_payload(
                    output,
                    json!({"kind": "projection", "size": payload.len()}),
                    &payload,
                )?,
                Ok(None) => send(
                    output,
                    json!({"kind": "error", "code": "missing", "message": "Inference not found."}),
                )?,
                Err(error) => {
                    send(
                        output,
                        json!({"kind": "error", "code": "database", "message": start.database.diagnostic(&error)}),
                    )?;
                    return Ok(());
                }
            }
            continue;
        }
        let cursor: Cursor =
            serde_json::from_value(frame).map_err(|_| "invalid inference cursor")?;
        if cursor.after_sequence < 0 || !(1..=500).contains(&cursor.limit) {
            send(
                output,
                json!({"kind": "error", "code": "invalid",
                "message": "Invalid inference cursor or page size."}),
            )?;
            continue;
        }
        let rows = match runtime.block_on(
            query(PAGE)
                .bind(cursor.inference_id)
                .bind(cursor.attempt_id)
                .bind(cursor.after_sequence)
                .bind(i64::from(cursor.limit))
                .bind(cursor.stream.kind())
                .fetch_all(&mut connection),
        ) {
            Ok(rows) => rows,
            Err(error) => {
                send(
                    output,
                    json!({"kind": "error", "code": "database",
                    "message": start.database.diagnostic(&error)}),
                )?;
                return Ok(());
            }
        };
        let Some(first) = rows.first() else {
            send(
                output,
                json!({"kind": "error", "code": "missing",
                "message": "Inference attempt not found."}),
            )?;
            continue;
        };
        let diagnostic = |error| start.database.diagnostic(&error);
        send(
            output,
            json!({"kind": "page",
                "attempt_id": first.try_get::<&str, _>("attempt_id").map_err(diagnostic)?,
                "status": first.try_get::<&str, _>("status").map_err(diagnostic)?
            }),
        )?;
        for row in &rows {
            let Some(sequence) = row
                .try_get::<Option<i32>, _>("sequence")
                .map_err(diagnostic)?
            else {
                continue;
            };
            let terminal: bool = row.try_get("terminal").map_err(diagnostic)?;
            let payload: &str = row.try_get("payload").map_err(diagnostic)?;
            let call_id: Option<&str> = row.try_get("call_id").map_err(diagnostic)?;
            // Length-prefix the existing JSONB encoding. Journal payloads do
            // not have to fit in the bounded control frames, and historical
            // numeric values are not rounded through an f64 conversion.
            send_payload(
                output,
                json!({
                    "kind": if terminal { "result" } else { cursor.stream.kind() },
                    "sequence": sequence, "call_id": call_id, "size": payload.len(),
                }),
                payload,
            )?;
        }
        send(output, json!({"kind": "end"}))?;
    }
    Ok(())
}

fn send_payload(
    output: &mut impl Write,
    header: serde_json::Value,
    payload: &str,
) -> Result<(), &'static str> {
    send(output, header)?;
    output
        .write_all(payload.as_bytes())
        .and_then(|()| output.flush())
        .map_err(|_| "could not send an inference payload")
}
