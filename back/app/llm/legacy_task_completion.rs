//! Recover a single completed legacy text generation without redispatching it.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use galaris_database::{Error, PgConnection, query_scalar};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::sse::{Decoder, decode_frame};
use crate::inference_result::Usage;

#[path = "legacy_task_read_completion.rs"]
mod task_read;
#[path = "legacy_task_chat_read_completion.rs"]
mod task_read_chat;
#[path = "legacy_task_detached_text.rs"]
mod detached;

#[derive(Deserialize)]
pub(super) struct Owner {
    task_id: String,
    current_attempt_id: String,
    run_id: String,
    agent_id: i32,
    model_id: i32,
    model_code: String,
    #[serde(default)]
    document_png: bool,
    #[serde(default)]
    document_png_group: bool,
    #[serde(default)]
    allow_document_jpeg: bool,
    #[serde(default)]
    task_read: bool,
    #[serde(default)]
    allow_chat_task_read: bool,
    #[serde(default)]
    document_task_read: bool,
    #[serde(default)]
    document_page_task_read: bool,
    #[serde(default)]
    detached_text: bool,
    #[serde(default)]
    task_text_history: Option<Value>,
    #[serde(default)]
    sequential_task_reads: bool,
}

// Use the physical-call run index to locate the exchange, including archived
// calls. The in-flight check also excludes an unsubmitted competing turn.
// In the Document branch, only historical nonterminal Mistral Chat exchanges
// can use the Chat wire proof. Other providers still require Responses.
const EVIDENCE: &str = "
WITH active AS MATERIALIZED (
    SELECT t.id, t.requester_user_id, a.attempt_number, a.started_at, a.lease_token, t.lease_expires_at,
           a.data->'agent_run' AS identity,
           CASE WHEN $10 THEN saved END AS read_checkpoint,
           ($10 AND COALESCE(saved #> '{data,version}' = '4'::jsonb, false)) AS v4_read,
           CASE WHEN $13 THEN saved->'result' END AS terminal_result,
           CASE WHEN $14 THEN saved END AS detached_checkpoint,
           CASE WHEN $14 THEN $15::jsonb END AS task_text_history,
           CASE WHEN $7 AND jsonb_typeof(t.data->'resource_uris') = 'array'
                     AND COALESCE(t.data->'attachments', '[]'::jsonb) = '[]'::jsonb
                     AND COALESCE(t.data->'file_ids', '[]'::jsonb) = '[]'::jsonb
                THEN t.data->'resource_uris' ELSE '[]'::jsonb END AS attachment_uris
      FROM public.tasks t
      JOIN public.task_attempts a ON a.task_id = t.id AND a.id = $2::text::uuid
      CROSS JOIN LATERAL (SELECT t.data->'_agent_run_checkpoint' AS saved) checkpoint
     WHERE t.id = $1::text::uuid AND t.agent_id = $4
       AND t.status = 'EXEC' AND NOT t.paused AND NOT t.cancel_requested AND t.deleted_at IS NULL
       AND t.lease_token = a.lease_token
       AND (NOT ($13 OR $17) AND t.lease_expires_at > statement_timestamp()
            OR ($13 OR $17) AND t.lease_expires_at <= statement_timestamp()
               AND a.data->'agent_checkpoint' = saved AND t.execution_result = saved->'result')
       AND a.status = 'CLAIMED' AND a.finished_at IS NULL
       AND a.data->'agent_run' = t.data->'_agent_run_identity'
       AND a.data #>> '{agent_run,driver_code}' = 'internal'
       AND a.data #>> '{agent_run,request_run_id}' = $3
       AND a.data #> '{agent_run,model_id}' = to_jsonb($5::integer)
       AND a.data #>> '{agent_run,model_code}' = $6
       AND saved ->> 'request_run_id' = $3 AND saved ->> 'runtime_run_id' = $3
       AND saved ->> 'driver_code' = 'internal'
       AND (NOT $13 AND saved->>'status' IN ('running', 'interrupted')
            OR $13 AND saved->>'status' = 'completed')
       AND saved #> '{data,resume_safe}' = 'true'::jsonb
       AND saved #> '{data,version}' IN ('1'::jsonb, '2'::jsonb, '3'::jsonb, '4'::jsonb, '5'::jsonb)
       AND (NOT $17 OR ($10 AND saved #> '{data,version}' = '4'::jsonb AND t.attempt_count = 1
                        AND a.attempt_number = 1))
       AND saved #>> '{data,objective_fingerprint}' = a.data #>> '{agent_run,objective_fingerprint}'
       AND (NOT $10 AND NOT $14 AND saved #> '{data,effects}' = '[]'::jsonb AND saved #> '{data,message_history}' = '[]'::jsonb
            OR $10 AND saved #> '{data,version}' = '5'::jsonb AND octet_length(saved::text) <= 2097152
            OR $10 AND NOT $12 AND NOT $13 AND NOT $16 AND saved #> '{data,version}' = '4'::jsonb
                    AND octet_length(saved::text) <= 2097152
            OR $14 AND saved#>'{data,version}' = '5'::jsonb AND saved->>'status' = 'interrupted'
                    AND octet_length(saved::text) <= 2097152 AND t.attempt_count = a.attempt_number
                    AND t.requester_user_id IS NOT NULL
                    AND COALESCE(t.data->'resource_uris', '[]'::jsonb) = '[]'::jsonb
                    AND COALESCE(t.data->'attachments', '[]'::jsonb) = '[]'::jsonb
                    AND COALESCE(t.data->'file_ids', '[]'::jsonb) = '[]'::jsonb)
       AND ($15::jsonb IS NULL OR (
           $14 AND NOT t.ai AND t.requester_agent_id IS NULL AND t.parent_id IS NULL AND t.source_task_id IS NULL
           AND t.messenger_connection_id IS NULL AND t.message_platform IS NULL
           AND t.message_group_id IS NULL AND t.messenger_message_id IS NULL
           AND t.messages = ($15::jsonb)->'messages'
       ))
       AND saved #> '{data,waiting_for_children}' IS DISTINCT FROM 'true'::jsonb
       AND saved #> '{data,amendment_resume}' IS DISTINCT FROM 'true'::jsonb
), physical AS MATERIALIZED (
    SELECT c.*, CASE WHEN c.provider_code IN ('deepseek', 'mistral') OR active.v4_read THEN jsonb_build_object(
               'input_tokens', c.input_tokens, 'output_tokens', c.output_tokens,
               'cache_read_tokens', c.cache_read_tokens, 'cache_write_tokens', c.cache_write_tokens,
               'reasoning_tokens', c.reasoning_tokens, 'requests', 1, 'tool_calls', 0, 'cost', c.cost,
               'token_quality', CASE WHEN c.usage = '{}'::jsonb THEN 'unknown' ELSE 'exact' END,
               'cost_quality', CASE WHEN NOT c.cost_estimated THEN 'exact'
                                    WHEN c.inference_cost <> 0 THEN 'estimated' ELSE 'unknown' END
           ) END AS observed_usage
      FROM public.llm_calls c JOIN active ON c.task_id = active.id
     WHERE c.agent_run_id = $3::text::uuid AND c.purpose = 'agent.exec'
     LIMIT 4
), evidence AS MATERIALIZED (
    SELECT i.id AS inference_id, ia.id AS inference_attempt_id, c.id AS call_id,
           old.id AS source_attempt_id, i.request->'body' AS body, ia.result,
           c.response_text, c.effective_model, c.upstream_request_id, c.provider_code, c.reasoning,
           c.usage - '_galaris_cost' AS wire_usage, c.observed_usage,
           i.request->>'protocol' AS protocol,
           file.proof AS attachment, active.read_checkpoint, active.detached_checkpoint, active.task_text_history, c.agent_id,
           prior.proofs->0 AS first, prior.proofs->1 AS second,
           prior.call_ids[1] AS first_call, prior.call_ids[2] AS second_call
      FROM active
      JOIN physical c ON c.task_id = active.id
      JOIN public.task_attempts old ON old.id = c.task_attempt_id AND old.task_id = active.id
      JOIN public.llm_inference_attempts ia ON ia.id = c.inference_attempt_id
      JOIN public.llm_inferences i ON i.id = ia.inference_id
      LEFT JOIN LATERAL (
          SELECT jsonb_agg(jsonb_build_object('body', initial.request->'body', 'upstream_id', earlier.upstream_request_id,
                                    'usage', first_attempt.result->'usage', 'cost', first_attempt.result->'cost',
                                    'observed_usage', earlier.observed_usage,
                                    'tool_calls', earlier.tool_calls, 'physical_id', earlier.id,
                                    'reasoning', earlier.reasoning, 'wire_usage', earlier.usage - '_galaris_cost')
                 ORDER BY earlier.started_at, earlier.id) AS proofs,
                 array_agg(earlier.id ORDER BY earlier.started_at, earlier.id) AS call_ids,
                 array_agg(earlier.completed_at ORDER BY earlier.started_at, earlier.id) AS completed_at,
                 array_agg(earlier.started_at ORDER BY earlier.started_at, earlier.id) AS started_at
            FROM physical earlier
            JOIN public.llm_inference_attempts first_attempt ON first_attempt.id = earlier.inference_attempt_id
            JOIN public.llm_inferences initial ON initial.id = first_attempt.inference_id
           WHERE $10 AND earlier.id <> c.id AND earlier.task_attempt_id = old.id
             AND earlier.agent_id = $4 AND earlier.llm_id = $5 AND earlier.effective_model = c.effective_model
             AND (NOT active.v4_read AND earlier.requester_user_id IS NOT DISTINCT FROM active.requester_user_id
                  OR active.v4_read AND earlier.requester_user_id IS NULL)
             AND earlier.status = 'completed' AND earlier.completed_at <= i.created_at
             AND earlier.deleted_at IS NULL AND earlier.fallback_from_llm_id IS NULL AND earlier.stream
             AND earlier.provider_code = c.provider_code AND NOT earlier.is_subscription
             AND (earlier.provider_code = 'openai-api' AND earlier.reasoning = '' OR (
                 ($11 OR $12) AND NOT $13 AND initial.request->>'protocol' = 'chat'
                 AND (earlier.provider_code = 'mistral' AND earlier.effective_model = 'mistral-small-2503'
                      AND earlier.reasoning = ''
                      OR $11 AND NOT $12 AND earlier.provider_code = 'deepseek'
                      AND earlier.effective_model = 'deepseek-v4-pro' AND earlier.reasoning <> ''
                      AND earlier.reasoning_effort = 'high' AND initial.request->>'reasoning_effort' = 'high'
                      AND initial.request#>>'{body,reasoning_effort}' = 'high'
                      AND first_attempt.result->'usage' = earlier.observed_usage)
                 AND earlier.fallback_profile_id IS NULL AND earlier.correlation_ref IS NULL
                 AND initial.request->>'profile_fallback' IS NULL
                 AND earlier.requested_model = initial.request#>>'{body,model}'
                 AND old.started_at <= earlier.started_at AND earlier.completed_at <= c.started_at
                 AND first_attempt.result->'cost' = to_jsonb(earlier.cost)
             ))
             AND (initial.request->>'protocol' = 'responses' OR (($11 OR ($12 AND earlier.provider_code = 'mistral'))
                  AND initial.request->>'protocol' = 'chat'
                  AND earlier.finish_reason = 'tool_calls' AND earlier.response_text = ''))
             AND (NOT $12 OR (earlier.finish_reason = 'tool_calls' AND earlier.response_text = ''))
             AND (NOT $13 OR (earlier.finish_reason = 'tool_calls' AND earlier.response_text = ''
                              AND first_attempt.result->'cost' = to_jsonb(earlier.cost)))
             AND initial.status = 'completed' AND initial.replay_of_id IS NULL
             AND (initial.requester_user_id IS NULL OR initial.requester_user_id IS NOT DISTINCT FROM active.requester_user_id)
             AND first_attempt.status = 'completed' AND first_attempt.completed_at IS NOT NULL
             AND first_attempt.result->'success' = 'true'::jsonb
             AND first_attempt.result #>> '{metadata,llm_call_id}' = earlier.id::text
             AND (SELECT count(*) FROM public.llm_calls x WHERE x.inference_attempt_id = first_attempt.id) = 1
             AND (SELECT count(*) FROM public.llm_inference_attempts x WHERE x.inference_id = initial.id) = 1
             AND initial.request->>'schema_version' = 'galaris.protocol-inference-request/v1'
             AND initial.request->'sdk_request' = 'true'::jsonb
             AND initial.request->>'protocol' = i.request->>'protocol'
             AND initial.request->>'purpose' = 'agent.exec'
             AND initial.request->>'task_id' = $1 AND initial.request->>'agent_run_id' = $3
             AND (NOT active.v4_read AND initial.request->>'task_attempt_id' = old.id::text
                  OR active.v4_read AND NOT (initial.request ? 'task_attempt_id'))
             AND initial.request->'agent_id' = to_jsonb($4::integer) AND initial.request->'llm_id' = to_jsonb($5::integer)
             AND initial.request->>'embedded_origin' IS NULL AND initial.request->>'deep_session_id' IS NULL
             AND initial.request->>'process_run_id' IS NULL AND initial.request->>'conversation_round_id' IS NULL
             AND initial.request->>'task_attachments' IS NULL AND initial.request->>'round_attachments' IS NULL
             AND initial.request #> '{body,stream}' = 'true'::jsonb
             AND (NOT active.v4_read AND initial.request#>>'{body,model}' = $6 OR active.v4_read AND (
                 earlier.provider_code = 'openai-api' AND initial.request->>'protocol' = 'responses'
                 AND earlier.effective_model = 'gpt-4.1' AND earlier.requested_model = earlier.effective_model
                 AND initial.request#>>'{body,model}' = earlier.effective_model
                 AND initial.request#>'{body,store}' = 'false'::jsonb
                 AND earlier.finish_reason = 'tool_calls' AND earlier.response_text = ''
                 AND earlier.fallback_profile_id IS NULL AND earlier.correlation_ref IS NULL
                 AND initial.request->>'profile_fallback' IS NULL
                 AND old.started_at <= earlier.started_at AND earlier.completed_at <= c.started_at
                 AND first_attempt.result->'usage' = earlier.observed_usage
                 AND first_attempt.result->'cost' = to_jsonb(earlier.cost)
             ))
             AND octet_length((initial.request->'body')::text) <= 2097152
             AND (NOT $16 OR (
                 earlier.provider_code = 'mistral' AND earlier.effective_model = 'mistral-small-2503'
                 AND initial.request#>'{body,parallel_tool_calls}' = 'false'::jsonb
                 AND first_attempt.result->'usage' = earlier.observed_usage
             ))
      ) prior ON $10
      LEFT JOIN LATERAL (
          SELECT jsonb_agg(
                     jsonb_build_object('uri', fa.uri, 'size_bytes', f.size_bytes, 'sha256', f.sha256,
                                        'media_type', f.media_type)
                     ORDER BY declared.position) AS proof
            FROM jsonb_array_elements_text(CASE
                   WHEN $8 AND jsonb_array_length(active.attachment_uris) BETWEEN 2 AND 4
                     OR NOT $8 AND jsonb_array_length(active.attachment_uris) = 1
                   THEN active.attachment_uris ELSE '[]'::jsonb END)
                 WITH ORDINALITY AS declared(uri, position)
            JOIN public.file_aliases fa ON fa.uri = declared.uri
            JOIN public.files f ON f.id = fa.file_id
            JOIN public.document_attachments a ON a.id = f.id
            JOIN public.documents d ON d.id = a.document_id
           WHERE fa.uri = 'document://' || a.document_id || '/attachments/' || a.id
             AND a.active AND d.deleted_at IS NULL
             AND f.backend = 'disk' AND (f.media_type = 'image/png' OR ($9 AND f.media_type = 'image/jpeg'))
             AND f.size_bytes BETWEEN 1 AND 8388608 AND f.deleted_at IS NULL AND f.purged_at IS NULL
             AND f.created_at <= i.created_at
          HAVING count(*) = jsonb_array_length(active.attachment_uris)
             AND count(DISTINCT fa.uri) = count(*) AND sum(f.size_bytes) <= 8388608
             AND count(*) FILTER (WHERE f.media_type = 'image/png') > 0
      ) file ON true
     WHERE (SELECT count(*) FROM physical) = CASE WHEN $16 THEN 3 WHEN $10 THEN 2 ELSE 1 END
       AND (SELECT count(*) FROM public.llm_calls sibling WHERE sibling.inference_attempt_id = ia.id) = 1
       AND (SELECT count(*) FROM public.llm_inference_attempts sibling WHERE sibling.inference_id = i.id) = 1
       AND NOT EXISTS (
           SELECT FROM public.llm_inferences pending WHERE pending.status IN
               ('prepared','queued','running','pausing','paused','stopping')
             AND pending.request->>'task_id' = $1 AND pending.request->>'agent_run_id' = $3
             AND pending.request->>'purpose' = 'agent.exec'
       )
       AND c.agent_id = $4 AND c.llm_id = $5 AND c.status = 'completed' AND c.completed_at IS NOT NULL
       AND (NOT active.v4_read AND c.requester_user_id IS NOT DISTINCT FROM active.requester_user_id
            OR active.v4_read AND c.requester_user_id IS NULL)
       AND c.deleted_at IS NULL AND c.fallback_from_llm_id IS NULL AND c.stream
       AND c.finish_reason = 'stop' AND c.response_text <> '' AND c.tool_calls = '[]'::jsonb
       AND (c.reasoning = '' OR $11 AND NOT $12 AND NOT $13 AND c.provider_code = 'deepseek'
            AND c.effective_model = 'deepseek-v4-pro' AND i.request->>'protocol' = 'chat')
       AND old.attempt_number <= active.attempt_number
       AND old.data #>> '{agent_run,driver_code}' = 'internal'
       AND old.data #>> '{agent_run,request_run_id}' = $3
       AND old.data #> '{agent_run,model_id}' = to_jsonb($5::integer)
       AND old.data #>> '{agent_run,model_code}' = $6
       AND old.data #>> '{agent_run,objective_fingerprint}' = active.identity->>'objective_fingerprint'
       AND old.data #> '{agent_run,reasoning_effort}' IS NOT DISTINCT FROM active.identity->'reasoning_effort'
       AND (NOT active.v4_read
                 AND old.data #> '{agent_run,executor_profile_effort}' IS NOT DISTINCT FROM active.identity->'executor_profile_effort'
            OR active.v4_read AND NOT (old.data->'agent_run' ? 'executor_profile_effort')
                 AND old.data #>> '{agent_run,effort}' = 'standard' AND active.identity->>'effort' = 'standard'
                 AND ($17 OR active.identity->>'executor_profile_effort' = 'standard'))
       AND i.status = 'completed' AND i.replay_of_id IS NULL AND ia.status = 'completed'
       AND ia.completed_at IS NOT NULL
       AND (i.requester_user_id IS NULL OR i.requester_user_id IS NOT DISTINCT FROM active.requester_user_id)
       AND ia.result->'success' = 'true'::jsonb AND ia.result #>> '{metadata,llm_call_id}' = c.id::text
       AND ia.result->>'result' = c.response_text
       AND i.request->>'schema_version' = 'galaris.protocol-inference-request/v1'
       AND i.request->'sdk_request' = 'true'::jsonb AND i.request->>'protocol' IN ('chat', 'responses')
       AND i.request->>'task_id' = $1 AND i.request->>'agent_run_id' = $3
       AND i.request->'agent_id' = to_jsonb($4::integer) AND i.request->'llm_id' = to_jsonb($5::integer)
       AND (NOT active.v4_read AND i.request->>'task_attempt_id' = old.id::text
            OR active.v4_read AND NOT (i.request ? 'task_attempt_id'))
       AND i.request->>'purpose' = 'agent.exec'
       AND i.request->>'embedded_origin' IS NULL AND i.request->>'deep_session_id' IS NULL
       AND i.request->>'process_run_id' IS NULL AND i.request->>'conversation_round_id' IS NULL
       AND i.request #> '{body,stream}' = 'true'::jsonb
       AND (i.request#>>'{body,model}' = $6 OR (($14 OR active.v4_read) AND i.request#>>'{body,model}' = c.effective_model))
       AND (NOT $13 OR (
           old.id = $2::text::uuid AND c.provider_code = 'openai-api' AND NOT c.is_subscription
           AND i.request->>'protocol' = 'responses' AND i.request#>'{body,store}' = 'false'::jsonb
           AND ($10 OR COALESCE(i.request#>'{body,tools}', '[]'::jsonb) = '[]'::jsonb)
           AND i.request->>'task_attachments' IS NULL AND i.request->>'round_attachments' IS NULL
           AND octet_length((i.request->'body')::text) <= 2097152
           AND ($10 OR active.terminal_result->'cost' = ia.result->'cost')
           AND ia.result->'cost' = to_jsonb(c.cost)
           AND active.terminal_result->>'result' = c.response_text
       ))
       AND (NOT $10 OR (
           jsonb_array_length(prior.proofs) = CASE WHEN $16 THEN 2 ELSE 1 END
           AND old.data->'agent_checkpoint' = active.read_checkpoint
           AND NOT c.is_subscription
           AND (c.provider_code = 'openai-api' OR (
               ($11 OR $12) AND NOT $13 AND i.request->>'protocol' = 'chat'
               AND (c.provider_code = 'mistral' AND c.effective_model = 'mistral-small-2503'
                    OR $11 AND NOT $12 AND c.provider_code = 'deepseek'
                    AND c.effective_model = 'deepseek-v4-pro' AND c.reasoning <> ''
                    AND c.reasoning_effort = 'high' AND i.request->>'reasoning_effort' = 'high'
                    AND i.request#>>'{body,reasoning_effort}' = 'high'
                    AND active.identity->>'reasoning_effort' = 'high' AND ia.result->'usage' = c.observed_usage)
               AND old.attempt_number = active.attempt_number - 1 AND old.lease_token <> active.lease_token
               AND old.status = 'RETRY' AND c.completed_at <= old.finished_at AND old.finished_at <= active.started_at
               AND c.fallback_profile_id IS NULL AND c.correlation_ref IS NULL
               AND i.request->>'profile_fallback' IS NULL AND c.requested_model = i.request#>>'{body,model}'
               AND ia.result->'cost' = to_jsonb(c.cost)
           ))
           AND (i.request->>'protocol' = 'responses' OR (($11 OR ($12 AND c.provider_code = 'mistral'))
                AND i.request->>'protocol' = 'chat'))
           AND i.request->>'task_attachments' IS NULL AND i.request->>'round_attachments' IS NULL
           AND octet_length((i.request->'body')::text) <= 2097152
           AND (NOT active.v4_read OR (
               c.provider_code = 'openai-api' AND i.request->>'protocol' = 'responses'
               AND c.effective_model = 'gpt-4.1' AND c.requested_model = c.effective_model
               AND i.request#>>'{body,model}' = c.effective_model
               AND i.request#>'{body,store}' = 'false'::jsonb
               AND (NOT $17 AND old.attempt_number = active.attempt_number - 1 AND old.lease_token <> active.lease_token
                    AND old.status = 'RETRY' AND c.completed_at <= old.finished_at AND old.finished_at <= active.started_at
                    OR $17 AND old.id = $2::text::uuid AND old.lease_token = active.lease_token
                           AND c.completed_at <= active.lease_expires_at AND ia.completed_at <= active.lease_expires_at)
               AND c.fallback_profile_id IS NULL AND c.correlation_ref IS NULL
               AND i.request->>'profile_fallback' IS NULL
               AND ia.result->'usage' = c.observed_usage AND ia.result->'cost' = to_jsonb(c.cost)
           ))
           AND (NOT $16 OR (
               c.provider_code = 'mistral' AND c.effective_model = 'mistral-small-2503'
               AND i.request#>'{body,parallel_tool_calls}' = 'false'::jsonb
               AND ia.result->'usage' = c.observed_usage AND prior.completed_at[1] <= prior.started_at[2]
           ))
       ))
       AND (NOT $7 OR (
           file.proof IS NOT NULL AND c.provider_code = 'openai-api' AND NOT c.is_subscription
           AND i.request->>'protocol' = 'responses'
           AND i.request->>'task_attachments' IS NULL AND i.request->>'round_attachments' IS NULL
           AND octet_length((i.request->'body')::text) <= 16777216
       ))
       AND (NOT $14 OR (
           old.attempt_number = active.attempt_number - 1 AND old.lease_token <> active.lease_token
           AND old.status = 'RETRY' AND old.started_at <= c.started_at
           AND c.completed_at <= old.finished_at AND old.finished_at <= active.started_at
           AND old.data->'agent_checkpoint' = active.detached_checkpoint
           AND NOT c.is_subscription
           AND c.fallback_profile_id IS NULL AND c.correlation_ref IS NULL
           AND ((c.provider_code = 'openai-api' AND i.request->>'protocol' = 'responses')
                OR (c.provider_code = 'mistral' AND c.effective_model = 'mistral-small-2503'
                    AND i.request->>'protocol' = 'chat'))
           AND ($15::jsonb IS NULL OR (c.provider_code = 'mistral' AND i.request->>'protocol' = 'chat'))
           AND i.request->>'profile_fallback' IS NULL
           AND c.requested_model = i.request#>>'{body,model}'
           AND i.request->>'task_attachments' IS NULL AND i.request->>'round_attachments' IS NULL
           AND octet_length((i.request->'body')::text) <= 2097152
           AND ia.result->'cost' = to_jsonb(c.cost)
       ))
), wire AS MATERIALIZED (
    SELECT e.inference_sequence AS seq, e.payload->'wire' AS payload
      FROM public.llm_call_events e JOIN evidence p ON p.call_id = e.call_id
     WHERE e.payload->>'kind' = 'wire' AND e.inference_sequence IS NOT NULL
     ORDER BY e.inference_sequence LIMIT 4097
), prior_wire AS MATERIALIZED (
    SELECT e.inference_sequence AS seq, e.payload->'wire' AS payload
      FROM public.llm_call_events e JOIN evidence p ON p.first_call = e.call_id
     WHERE $10 AND e.payload->>'kind' = 'wire' AND e.inference_sequence IS NOT NULL
     ORDER BY e.inference_sequence LIMIT 4097
), second_wire AS MATERIALIZED (
    SELECT e.inference_sequence AS seq, e.payload->'wire' AS payload
      FROM public.llm_call_events e JOIN evidence p ON p.second_call = e.call_id
     WHERE e.payload->>'kind' = 'wire' AND e.inference_sequence IS NOT NULL
     ORDER BY e.inference_sequence LIMIT 4097
)
SELECT jsonb_build_object(
    'inference_id', p.inference_id, 'inference_attempt_id', p.inference_attempt_id, 'call_id', p.call_id,
    'source_attempt_id', p.source_attempt_id, 'result', p.result, 'body', p.body,
    'text', p.response_text, 'model', p.effective_model, 'protocol', p.protocol, 'attachment', p.attachment,
    'upstream_id', p.upstream_request_id, 'provider_code', p.provider_code,
    'reasoning', p.reasoning, 'wire_usage', p.wire_usage, 'observed_usage', p.observed_usage,
    'read_checkpoint', p.read_checkpoint, 'detached_checkpoint', p.detached_checkpoint, 'first', p.first,
    'second', p.second,
    'task_text_history', p.task_text_history, 'task_agent', p.agent_id,
    'first_wire', (SELECT CASE WHEN count(*) BETWEEN 2 AND 4096 AND count(DISTINCT seq) = count(*)
                           AND sum(octet_length(payload::text)) <= 4194304
                         THEN jsonb_agg(payload ORDER BY seq) END FROM prior_wire),
    'second_wire', (SELECT CASE WHEN count(*) BETWEEN 2 AND 4096 AND count(DISTINCT seq) = count(*)
                            AND sum(octet_length(payload::text)) <= 4194304
                          THEN jsonb_agg(payload ORDER BY seq) END FROM second_wire),
    'wire', (SELECT CASE WHEN count(*) BETWEEN 2 AND 4096 AND count(DISTINCT seq) = count(*)
                           AND sum(octet_length(payload::text)) <= 4194304
                         THEN jsonb_agg(payload ORDER BY seq) END FROM wire)
)::text FROM evidence p";

fn allows_final_text(body: &Value, responses: bool) -> bool {
    // Text is terminal only if the original request did not mandate a
    // call or validate the reply against a non-text output contract.
    for choice in [&body["tool_choice"], &body["function_call"]] {
        if !choice.is_null() && !matches!(choice.as_str(), Some("auto" | "none")) {
            return false;
        }
    }
    for format in [&body["response_format"], &body["text"]["format"]] {
        if !format.is_null() && format["type"] != "text" {
            return false;
        }
    }
    // A saved provider thread might hide a tool turn outside this attempt.
    !responses || (body["previous_response_id"].is_null() && body["conversation"].is_null())
}

fn plain_request(body: &Value, responses: bool) -> bool {
    if !allows_final_text(body, responses) {
        return false;
    }
    let messages = if responses {
        if let Some(input) = body["input"].as_str() {
            return !input.trim().is_empty();
        }
        &body["input"]
    } else {
        &body["messages"]
    };
    let Some(messages) = messages.as_array() else { return false; };
    if messages.last().is_none_or(|message| message["role"] != "user") {
        return false;
    }
    messages.iter().all(|message| plain_message(message, responses))
}

fn plain_message(message: &Value, responses: bool) -> bool {
    matches!(message["role"].as_str(), Some("system" | "developer" | "user" | "assistant"))
        && message.as_object().is_some_and(|fields| {
            fields.keys().all(|key| matches!(key.as_str(), "role" | "content" | "name")
                || (responses && key == "type" && fields[key] == "message"))
        })
        && (message["content"].is_string() || message["content"].as_array().is_some_and(|parts| {
            let expected = if !responses {
                "text"
            } else if message["role"] == "assistant" {
                "output_text"
            } else {
                "input_text"
            };
            !parts.is_empty() && parts.iter().all(|part| text_part(part, expected).is_some())
        }))
}

fn text_part<'a>(part: &'a Value, kind: &str) -> Option<&'a str> {
    (part["type"] == kind && part.as_object()?.len() == 2).then_some(part["text"].as_str()?)
}

fn document_image_inputs(evidence: &Value) -> Option<(&[Value], &[Value])> {
    let body = &evidence["body"];
    if evidence["protocol"] != "responses" || !allows_final_text(body, true)
        || !(body["tools"].is_null() || body["tools"].as_array().is_some_and(Vec::is_empty))
    {
        return None;
    }
    let (current, preamble) = body["input"].as_array()?.split_last()?;
    if preamble.iter().any(|message| {
        !matches!(message["role"].as_str(), Some("system" | "developer"))
            || !plain_message(message, true)
    }) || current["role"] != "user" || current.as_object()?.len() != 2
    {
        return None;
    }
    let (prompt, images) = current["content"].as_array()?.split_first()?;
    let receipts = evidence["attachment"].as_array()?.as_slice();
    if text_part(prompt, "input_text")?.trim().is_empty()
        || receipts.is_empty() || receipts.len() > 4 || images.len() != 2 * receipts.len()
    {
        return None;
    }
    Some((images, receipts))
}

fn retained_document_image(parts: &[Value], receipt: &Value) -> Option<Vec<u8>> {
    let [source, image] = parts else { return None };
    let uri = receipt["uri"].as_str()?;
    if text_part(source, "input_text")? != format!("[Native media for {uri}]")
        || image.as_object()?.len() != 3 || image["type"] != "input_image" || image["detail"] != "auto"
    {
        return None;
    }
    let size = usize::try_from(receipt["size_bytes"].as_u64()?).ok()?;
    let (url_prefix, magic, trailer) = match receipt["media_type"].as_str()? {
        "image/png" => ("data:image/png;base64,", &b"\x89PNG\r\n\x1a\n"[..], &b""[..]),
        "image/jpeg" => ("data:image/jpeg;base64,", &b"\xff\xd8\xff"[..], &b"\xff\xd9"[..]),
        _ => return None,
    };
    let encoded = image["image_url"].as_str()?.strip_prefix(url_prefix)?;
    if size == 0 || size > 8388608 || encoded.len() != size.div_ceil(3) * 4 {
        return None;
    }
    let bytes = STANDARD.decode(encoded).ok()?;
    // The full retained SDK input must match the independent immutable file
    // fingerprint. LLM Call trace images are redacted or resized by design.
    (bytes.len() == size && bytes.starts_with(magic) && bytes.ends_with(trailer)).then_some(bytes)
}

#[derive(Default)]
struct ChatProof {
    id: String,
    text: String,
    reasoning: String,
    usage: Option<Value>,
    reasoned_read: bool,
    verify_usage: bool,
    stop: bool,
    done: bool,
}

impl ChatProof {
    fn event(&mut self, data: &str, model: &str) -> Result<(), &'static str> {
        if self.done {
            return Err("Chat data followed the retained terminator");
        }
        if data == "[DONE]" {
            if !self.stop {
                return Err("Chat stream ended without a final text stop");
            }
            self.done = true;
            return Ok(());
        }
        let frame: Value = serde_json::from_str(data).map_err(|_| "invalid retained Chat data")?;
        if frame["object"] != "chat.completion.chunk" || frame["model"] != model || !frame["error"].is_null() {
            return Err("Chat frame does not match the retained provider model");
        }
        if self.verify_usage && frame.as_object().is_none_or(|fields| fields.keys().any(|key| {
            !matches!(key.as_str(), "id" | "created" | "model" | "object" | "system_fingerprint" | "service_tier" | "choices" | "usage")
        })) {
            return Err("opaque retained reasoning frame");
        }
        let Some(id) = frame["id"].as_str().filter(|id| !id.is_empty()) else {
            return Err("Chat frame has no provider identity");
        };
        if self.id.is_empty() {
            id.clone_into(&mut self.id);
        } else if self.id != id {
            return Err("Chat response identity changed");
        }
        match frame["choices"].as_array().map(Vec::as_slice) {
            Some([]) if self.stop && frame["usage"].is_object() => {
                if self.verify_usage && self.usage.replace(frame["usage"].clone()).is_some() {
                    return Err("duplicate terminal usage");
                }
            }
            Some([choice]) if !self.stop && choice["index"] == 0 => {
                if choice.as_object().is_none_or(|fields| {
                    fields.keys().any(|key| !matches!(key.as_str(), "index" | "delta" | "finish_reason" | "logprobs"))
                }) {
                    return Err("unrecognized retained Chat choice");
                }
                let delta = choice["delta"].as_object().ok_or("missing retained Chat delta")?;
                if delta.keys().any(|key| !matches!(key.as_str(), "role" | "content")
                        && !(self.reasoned_read && key == "reasoning_content"))
                    || delta.get("role").is_some_and(|role| role != "assistant")
                    || delta.get("content").is_some_and(|part| !part.is_null() && !part.is_string())
                {
                    return Err("retained Chat delta is not plain text");
                }
                if let Some(value) = delta.get("reasoning_content") {
                    let thought = value.as_str().ok_or("invalid retained reasoning")?;
                    if !self.text.is_empty() || self.reasoning.len() + thought.len() > 65536 {
                        return Err("unexpected retained reasoning order or size");
                    }
                    self.reasoning.push_str(thought);
                }
                if let Some(text) = delta.get("content").and_then(Value::as_str) {
                    self.text.push_str(text);
                }
                if !choice["finish_reason"].is_null() {
                    if choice["finish_reason"] != "stop" {
                        return Err("retained Chat is not a successful text stop");
                    }
                    self.stop = true;
                }
            }
            _ => return Err("ambiguous retained Chat choices"),
        }
        Ok(())
    }
}

#[derive(Default)]
struct ResponsesProof {
    id: String,
    sequence: u64,
    item_id: String,
    text: String,
    part_open: bool,
    text_finished: bool,
    part_finished: bool,
    item_done: Option<Value>,
    done: bool,
    trailer: bool,
}

fn empty_details(part: &Value, field: &str) -> bool {
    part[field].is_null() || part[field].as_array().is_some_and(Vec::is_empty)
}

fn output_text(part: &Value, text: &str) -> bool {
    part["type"] == "output_text" && part["text"] == text
        && empty_details(part, "annotations") && empty_details(part, "logprobs")
        && part.as_object().is_some_and(|fields| {
            fields.keys().all(|key| matches!(key.as_str(), "type" | "text" | "annotations" | "logprobs"))
        })
}

fn assistant_message(item: &Value, status: &str) -> bool {
    item["type"] == "message" && item["role"] == "assistant" && item["status"] == status
        && (item["phase"].is_null() || item["phase"] == "final_answer")
        && item.as_object().is_some_and(|fields| {
            fields.keys().all(|key| matches!(key.as_str(), "type" | "role" | "status" | "phase" | "id" | "content"))
        })
}

impl ResponsesProof {
    fn event(&mut self, data: &str, model: &str) -> Result<(), &'static str> {
        if self.done && !self.trailer && data == "[DONE]" {
            self.trailer = true;
            return Ok(());
        }
        if self.done {
            return Err("data followed the retained Responses terminal event");
        }
        let frame: Value = serde_json::from_str(data).map_err(|_| "invalid retained Responses data")?;
        if frame["sequence_number"].as_u64() != Some(self.sequence) {
            return Err("the retained Responses sequence is incomplete");
        }
        self.sequence += 1;
        let message = &frame["item"];
        let address = frame["output_index"] == 0 && !self.item_id.is_empty() && frame["item_id"] == self.item_id;
        let part_address = address && frame["content_index"] == 0;
        match frame["type"].as_str() {
            Some("response.created") if self.sequence == 1 => {
                let response = &frame["response"];
                if response["object"] != "response" || response["model"] != model
                    || response["status"] != "in_progress" || !empty_details(response, "output")
                {
                    return Err("missing original Responses creation");
                }
                self.id = response["id"].as_str().filter(|id| !id.is_empty())
                    .ok_or("missing original response identity")?.to_owned();
            }
            Some("response.in_progress") if self.sequence == 2 && !self.id.is_empty()
                && frame["response"]["object"] == "response" && frame["response"]["id"] == self.id
                && frame["response"]["model"] == model && frame["response"]["status"] == "in_progress"
                && empty_details(&frame["response"], "output") => {}
            Some("response.output_item.added") if !self.id.is_empty() && self.item_id.is_empty()
                && frame["output_index"] == 0 && assistant_message(message, "in_progress")
                && empty_details(message, "content") => {
                self.item_id = message["id"].as_str().filter(|id| !id.is_empty())
                    .ok_or("missing original text item identity")?.to_owned();
            }
            Some("response.content_part.added") if part_address && !self.part_open
                && output_text(&frame["part"], "") => self.part_open = true,
            Some("response.output_text.delta") if part_address && self.part_open && !self.text_finished => {
                self.text.push_str(frame["delta"].as_str().ok_or("invalid text delta")?);
            }
            Some("response.output_text.done") if part_address && self.part_open && !self.text_finished
                && frame["text"] == self.text => self.text_finished = true,
            Some("response.content_part.done") if part_address && self.text_finished && !self.part_finished
                && output_text(&frame["part"], &self.text) => self.part_finished = true,
            Some("response.output_item.done") if self.part_finished && self.item_done.is_none()
                && frame["output_index"] == 0 && message["id"] == self.item_id
                && assistant_message(message, "completed") => {
                let Some([part]) = message["content"].as_array().map(Vec::as_slice) else {
                    return Err("missing completed text part");
                };
                if !output_text(part, &self.text) {
                    return Err("completed text item disagrees with the retained text");
                }
                self.item_done = Some(message.clone());
            }
            Some("response.completed") => {
                let response = &frame["response"];
                let item = self.item_done.as_ref().ok_or("the retained text item did not complete")?;
                if response["object"] != "response" || response["status"] != "completed"
                    || response["id"] != self.id || response["model"] != model
                    || !response["error"].is_null() || !response["incomplete_details"].is_null()
                {
                    return Err("the retained terminal response does not match the original exchange");
                }
                match response["output"].as_array().map(Vec::as_slice) {
                    // Some Responses bridges omit output from the terminal envelope
                    // after streaming the complete, individually identified item.
                    Some([]) => {}
                    Some([final_item]) if final_item == item => {}
                    _ => return Err("the retained terminal snapshot disagrees with its item"),
                }
                self.done = true;
            }
            _ => return Err("unexpected or opaque retained Responses evidence"),
        }
        Ok(())
    }
}

fn verified(mut evidence: Value, attachment: Option<Value>, read: Option<Value>) -> Option<String> {
    let responses = match evidence["protocol"].as_str()? {
        "chat" => false,
        "responses" => true,
        _ => return None,
    };
    if attachment.is_none() && read.is_none() && !plain_request(&evidence["body"], responses) {
        return None;
    }
    let model = evidence["model"].as_str().filter(|model| !model.is_empty())?;
    let (headers, chunks) = evidence["wire"].as_array()?.split_first()?;
    if headers["phase"] != "headers" || headers["stream"] != true
        || !headers["status"].as_i64().is_some_and(|status| (200..300).contains(&status))
    {
        return None;
    }
    let mut decoder = Decoder::default();
    let reasoned_read = read.as_ref().is_some_and(|receipt| receipt["first_thinking_sha256"].is_string());
    let paired_read = read.as_ref().is_some_and(Value::is_array);
    let mut chat = ChatProof { reasoned_read, verify_usage: reasoned_read || paired_read, ..ChatProof::default() };
    let mut response = ResponsesProof::default();
    for frame in chunks {
        if frame["phase"] != "chunk" {
            return None;
        }
        decode_frame(&mut decoder, &json!({"chunk": frame["data"]}), |data| {
            if responses { response.event(data, model) } else { chat.event(data, model) }
        }).ok()?;
    }
    decoder.finish().ok()?;
    if reasoned_read && (chat.reasoning.trim().is_empty() || evidence["reasoning"] != chat.reasoning
        || chat.usage.as_ref() != Some(&evidence["wire_usage"]))
    {
        return None;
    }
    if paired_read && (chat.usage.as_ref() != Some(&evidence["wire_usage"])
        || evidence["result"]["usage"] != evidence["observed_usage"]
        || evidence["first"]["usage"] != evidence["first"]["observed_usage"])
    {
        return None;
    }
    if !evidence["detached_checkpoint"].is_null() {
        let matches = if responses {
            response.done && detached::verify(&evidence, &response.id, &response.text, Some(&response.item_id))
        } else {
            chat.done && evidence["upstream_id"] == chat.id
                && detached::verify(&evidence, &chat.id, &chat.text, None)
        };
        if !matches {
            return None;
        }
    }
    let (id, text) = if responses && response.done && evidence["upstream_id"] == response.id {
        (response.id, response.text)
    } else if !responses && chat.done && (read.is_none() || evidence["upstream_id"] == chat.id) {
        (chat.id, chat.text)
    } else {
        return None;
    };
    if text.trim().is_empty() || evidence["text"] != text {
        return None;
    }
    let result = &mut evidence["result"];
    if reasoned_read {
        let [thought, answer] = result["messages"].as_array()?.as_slice() else { return None };
        if result["tools_used"] != json!(["thinking"]) || thought["type"] != "tool"
            || thought["tool_name"] != "thinking" || thought["content"] != chat.reasoning
            || answer["type"] != "text" || answer["content"] != text
        {
            return None;
        }
        // The private trace remains unchanged in its checkpoint and provider journal.
        // The host may deliver only the terminal text and the separately authorized read.
        result["messages"] = json!([answer.clone()]);
        result["tools_used"] = json!([]);
    }
    if result["tools_used"].as_array().is_none_or(|tools| !tools.is_empty())
        || !result["structured_output"].is_null()
    {
        return None;
    }
    evidence.as_object_mut()?.retain(|key, _| {
        matches!(key.as_str(), "inference_id" | "inference_attempt_id" | "call_id" | "source_attempt_id" | "result")
    });
    evidence["provider_response_id"] = json!(id);
    if let Some(attachment) = attachment {
        evidence["attachment"] = attachment;
    }
    if let Some(read) = read {
        evidence["task_read"] = read;
    }
    Some(evidence.to_string())
}

#[derive(Clone, Copy)]
enum ReadMode { Resume, Terminal, ExpiredV4 }

pub(super) async fn read(database: &mut PgConnection, owner: Owner) -> Result<Option<String>, Error> {
    read_inner(database, owner, ReadMode::Resume).await
}

/// Read only an already-confirmed historical plain Responses exchange.
///
/// The caller owns the expired Task and source-attempt locks. This operation
/// never changes either row or permits any inference admission. The expired
/// mode is deliberately not exposed by the inference-cursor request.
pub async fn read_terminal_plain(
    database: &mut PgConnection, task: &str, attempt: &str, run: &str, agent_id: i32,
    model_id: i32, model_code: &str,
) -> Result<Option<Value>, Error> {
    read_terminal(database, task, attempt, run, agent_id, model_id, model_code, None).await
}

/// Read a historical terminal supported by a single proven task_get return.
/// The caller still owns live Task and native Service authorization.
pub async fn read_terminal_task_get(
    database: &mut PgConnection, task: &str, attempt: &str, run: &str, agent_id: i32,
    model_id: i32, model_code: &str,
) -> Result<Option<Value>, Error> {
    read_terminal(database, task, attempt, run, agent_id, model_id, model_code, Some(false)).await
}

/// Prove an already-terminal SDK run containing one full native Text Document
/// read. Live Service and archived Document authority belong to the caller.
pub async fn read_terminal_document(
    database: &mut PgConnection, task: &str, attempt: &str, run: &str, agent_id: i32,
    model_id: i32, model_code: &str,
) -> Result<Option<Value>, Error> {
    read_terminal(database, task, attempt, run, agent_id, model_id, model_code, Some(true)).await
}

/// Verify and account for both already completed Responses exchanges on the
/// original expired v4 lease. The Task owner holds the locks and separately
/// authorizes the author, Service and exact target before publishing.
pub async fn read_expired_v4_task_get(
    database: &mut PgConnection, task: &str, attempt: &str, run: &str, agent_id: i32,
    model_id: i32, model_code: &str,
) -> Result<Option<Value>, Error> {
    let Some(mut evidence) = read_locked(database, task, attempt, run, agent_id, model_id, model_code,
                                          Some(false), ReadMode::ExpiredV4).await? else { return Ok(None) };
    let Some(first) = evidence["task_read"]["first_cost"].as_f64() else { return Ok(None) };
    let Some(last) = evidence["result"]["cost"].as_f64() else { return Ok(None) };
    if first < 0.0 || last < 0.0 || !(first + last).is_finite() { return Ok(None); }
    let mut usage = Usage::from_message(&evidence["task_read"]["first_usage"]);
    usage.merge(&Usage::from_message(&evidence["result"]["usage"]));
    let mut usage = usage.value();
    usage["tool_calls"] = json!(1);
    evidence["result"]["usage"] = usage;
    evidence["result"]["cost"] = json!(first + last);
    Ok(Some(evidence))
}

async fn read_terminal(
    database: &mut PgConnection, task: &str, attempt: &str, run: &str, agent_id: i32,
    model_id: i32, model_code: &str, document: Option<bool>,
) -> Result<Option<Value>, Error> {
    read_locked(database, task, attempt, run, agent_id, model_id, model_code, document, ReadMode::Terminal).await
}

async fn read_locked(
    database: &mut PgConnection, task: &str, attempt: &str, run: &str, agent_id: i32,
    model_id: i32, model_code: &str, document: Option<bool>, mode: ReadMode,
) -> Result<Option<Value>, Error> {
    read_inner(database, Owner {
        task_id: task.to_owned(), current_attempt_id: attempt.to_owned(), run_id: run.to_owned(),
        agent_id, model_id, model_code: model_code.to_owned(),
        document_png: false, document_png_group: false, allow_document_jpeg: false,
        task_read: document.is_some(), allow_chat_task_read: false,
        document_task_read: document == Some(true), document_page_task_read: false,
        detached_text: false,
        task_text_history: None,
        sequential_task_reads: false,
    }, mode).await?.map(|evidence| serde_json::from_str(&evidence)
        .map_err(|_| Error::Protocol("invalid confirmed historical Task exchange".into()))).transpose()
}

async fn read_inner(database: &mut PgConnection, owner: Owner, mode: ReadMode) -> Result<Option<String>, Error> {
    let terminal = matches!(mode, ReadMode::Terminal);
    let expired_v4 = matches!(mode, ReadMode::ExpiredV4);
    if (owner.document_png_group && !owner.document_png)
        || (owner.allow_document_jpeg && !owner.document_png_group)
        || (owner.task_read && owner.document_png)
        || (owner.allow_chat_task_read && !owner.task_read)
        || (owner.document_task_read && (!owner.task_read || owner.allow_chat_task_read))
        || (owner.document_page_task_read && !owner.document_task_read)
        || (owner.detached_text && (owner.task_read || owner.document_png || terminal))
        || (owner.task_text_history.is_some() && !owner.detached_text)
        || (owner.sequential_task_reads && (!owner.allow_chat_task_read || owner.document_task_read || terminal))
    {
        return Ok(None);
    }
    let evidence: Option<String> = query_scalar(EVIDENCE)
        .bind(owner.task_id)
        .bind(owner.current_attempt_id)
        .bind(&owner.run_id)
        .bind(owner.agent_id)
        .bind(owner.model_id)
        .bind(owner.model_code)
        .bind(owner.document_png)
        .bind(owner.document_png_group)
        .bind(owner.allow_document_jpeg)
        .bind(owner.task_read)
        .bind(owner.allow_chat_task_read)
        .bind(owner.document_task_read)
        .bind(terminal)
        .bind(owner.detached_text)
        .bind(owner.task_text_history)
        .bind(owner.sequential_task_reads)
        .bind(expired_v4)
        .fetch_optional(&mut *database).await?;
    let Some(evidence) = evidence.and_then(|payload| serde_json::from_str::<Value>(&payload).ok()) else {
        return Ok(None);
    };
    let attachment = if owner.document_png {
        let Some((parts, receipts)) = document_image_inputs(&evidence) else { return Ok(None) };
        let mut proven = Vec::with_capacity(receipts.len());
        for (pair, receipt) in parts.chunks_exact(2).zip(receipts) {
            let Some(bytes) = retained_document_image(pair, receipt) else { return Ok(None) };
            let digest: String = query_scalar("SELECT encode(sha256($1::bytea), 'hex')")
                .bind(bytes).fetch_one(&mut *database).await?;
            if receipt["sha256"] != digest {
                return Ok(None);
            }
            let mut proof = json!({"uri": receipt["uri"], "size_bytes": receipt["size_bytes"]});
            if receipt["media_type"] == "image/jpeg" {
                proof["media_type"] = json!("image/jpeg");
            }
            proven.push(proof);
        }
        if owner.document_png_group { Some(Value::Array(proven)) } else { proven.pop() }
    } else {
        None
    };
    let read = if owner.document_task_read {
        let Some(task_read::DocumentReadProof { projection: mut proof, content, page_blocks }) =
            task_read::verify_document(&evidence, &owner.run_id, owner.document_page_task_read, terminal)
        else { return Ok(None) };
        // These are retained tool-return bytes, not a document read. Keep
        // them in the historical journal and send only its digest to Document.
        let digest: String = query_scalar("SELECT encode(sha256($1::bytea), 'hex')")
            .bind(content).fetch_one(&mut *database).await?;
        proof["content_sha256"] = json!(digest);
        if let Some(blocks) = page_blocks {
            let digest: String = query_scalar("SELECT encode(sha256($1::bytea), 'hex')")
                .bind(blocks).fetch_one(&mut *database).await?;
            proof["document_page"]["blocks_sha256"] = json!(digest);
        }
        Some(proof)
    } else if owner.task_read {
        let proof = match evidence["protocol"].as_str() {
            Some("responses") if terminal => task_read::verify_terminal(&evidence, &owner.run_id),
            Some("responses") if expired_v4 => task_read::verify_expired_v4(&evidence, &owner.run_id),
            Some("responses") => task_read::verify(&evidence, &owner.run_id),
            Some("chat") if owner.allow_chat_task_read => task_read_chat::verify(&evidence, &owner.run_id),
            _ => None,
        };
        let Some(proof) = proof else { return Ok(None) };
        Some(proof)
    } else {
        None
    };
    Ok(verified(evidence, attachment, read))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verified(evidence: Value) -> Option<String> {
        super::verified(evidence, None, None)
    }

    fn wire_chunks(wire: &str) -> Value {
        let split = wire.len() / 2;
        json!([{"phase":"headers", "status":200, "stream":true},
            {"phase":"chunk", "data":STANDARD.encode(&wire.as_bytes()[..split])},
            {"phase":"chunk", "data":STANDARD.encode(&wire.as_bytes()[split..])}])
    }

    fn evidence(delta: Value, finish: &str, terminator: bool) -> Value {
        let frame = json!({
            "id": "test-provider-id", "object": "chat.completion.chunk", "model": "historical-model",
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
        });
        let wire = format!("data: {frame}\n\n{}", if terminator { "data: [DONE]\n\n" } else { "" });
        json!({
            "body": {"messages": [{"role":"user", "content":"Synthetic prompt"}]},
            "model":"historical-model", "text":"Synthetic answer", "protocol":"chat",
            "result": {"tools_used":[]},
            "wire": wire_chunks(&wire),
        })
    }

    #[test]
    fn requires_the_exact_completed_plain_text_stream() {
        let delta = json!({"role":"assistant", "content":"Synthetic answer"});
        let final_text = evidence(delta.clone(), "stop", true);
        let outcome: Value = serde_json::from_str(&verified(final_text.clone()).unwrap()).unwrap();
        assert_eq!(outcome["provider_response_id"], "test-provider-id");
        assert!(outcome.get("wire").is_none());
        assert!(verified(evidence(delta.clone(), "stop", false)).is_none());
        assert!(verified(evidence(delta, "length", true)).is_none());
        for field in ["reasoning", "function_call", "tool_calls", "audio"] {
            let mut opaque = json!({"content":"Synthetic answer"});
            opaque[field] = json!("provider-owned");
            assert!(verified(evidence(opaque, "stop", true)).is_none());
        }
        let mut changed = final_text.clone();
        changed["text"] = json!("Different paid result");
        assert!(verified(changed).is_none());
        let mut attached = final_text;
        attached["body"]["messages"][0]["content"] = json!([{"type":"image_url", "image_url":"opaque"}]);
        assert!(verified(attached).is_none());
    }

    fn response_events() -> Vec<Value> {
        let mut part = json!({"type":"output_text", "annotations":[], "text":"Synthetic answer"});
        let item = json!({"type":"message", "id":"text-item", "role":"assistant", "status":"completed", "content":[part]});
        let mut response = json!({"object":"response", "model":"historical-model",
            "id":"response-id", "status":"completed", "output":[item]});
        let mut completion = vec![
            json!({"type":"response.output_text.delta", "item_id":"text-item", "output_index":0, "content_index":0, "delta":"Synthetic answer"}),
            json!({"type":"response.output_text.done", "item_id":"text-item", "output_index":0, "content_index":0, "text":"Synthetic answer"}),
            json!({"type":"response.content_part.done", "item_id":"text-item", "output_index":0, "content_index":0, "part":part}),
            json!({"type":"response.output_item.done", "output_index":0, "item":item}),
            json!({"type":"response.completed", "response":response}),
        ];
        response["output"] = json!([]);
        response["status"] = json!("in_progress");
        part["text"] = json!("");
        let mut events = vec![
            json!({"type":"response.created", "response":response}),
            json!({"type":"response.output_item.added", "output_index":0, "item":{
                "type":"message", "id":"text-item", "role":"assistant", "status":"in_progress", "content":[]
            }}),
            json!({"type":"response.content_part.added", "item_id":"text-item", "output_index":0, "content_index":0, "part":part}),
        ];
        events.append(&mut completion);
        for (index, event) in events.iter_mut().enumerate() {
            event["sequence_number"] = json!(index);
        }
        events
    }

    fn responses_evidence(events: &[Value]) -> Value {
        let wire: String = events.iter().map(|event| format!("data: {event}\n\n")).collect();
        json!({
            "body": {"input":[{"role":"user", "type":"message", "content":[{"type":"input_text", "text":"Synthetic prompt"}]}]},
            "model":"historical-model", "upstream_id":"response-id",
            "text":"Synthetic answer", "protocol":"responses",
            "result":{"tools_used":[]}, "wire":wire_chunks(&wire),
        })
    }

    #[test]
    fn responses_requires_matching_creation_items_and_terminal_identity() {
        let events = response_events();
        assert!(verified(responses_evidence(&events)).is_some());
        let mut empty_terminal = events.clone();
        empty_terminal.last_mut().unwrap()["response"]["output"] = json!([]);
        assert!(verified(responses_evidence(&empty_terminal)).is_some());
        assert!(verified(responses_evidence(&events[..events.len() - 1])).is_none());
        let mut mismatched = events.clone();
        mismatched.last_mut().unwrap()["response"]["id"] = json!("another-response");
        assert!(verified(responses_evidence(&mismatched)).is_none());
        let mut unknown = events.clone();
        unknown[1]["item"]["type"] = json!("reasoning");
        assert!(verified(responses_evidence(&unknown)).is_none());
        let mut missing_item = empty_terminal;
        missing_item.remove(missing_item.len() - 2);
        missing_item.last_mut().unwrap()["sequence_number"] = json!(missing_item.len() - 1);
        assert!(verified(responses_evidence(&missing_item)).is_none());
        let mut foreign_thread = responses_evidence(&events);
        foreign_thread["body"]["previous_response_id"] = json!("external-thread");
        assert!(verified(foreign_thread).is_none());
        let mut mandatory_tool = responses_evidence(&events);
        mandatory_tool["body"]["tool_choice"] = json!("required");
        assert!(verified(mandatory_tool).is_none());
        let mut structured = responses_evidence(&events);
        structured["body"]["text"] = json!({"format":{"type":"json_schema"}});
        assert!(verified(structured).is_none());
        let mut mismatched_call = responses_evidence(&events);
        mismatched_call["upstream_id"] = json!("foreign-response");
        assert!(verified(mismatched_call).is_none());
    }
}
