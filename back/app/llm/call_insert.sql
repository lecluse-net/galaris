-- Only initial call fields are accepted from the host. Lifecycle, billing and
-- audit columns are supplied by this transaction.
INSERT INTO public.llm_calls (
    id, inference_attempt_id, deep_session_id, deep_submission_id, task_id, task_attempt_id,
    agent_run_id, conversation_round_id, process_run_id, media_generation_id, requester_user_id,
    correlation_ref, api_token_label, purpose, agent_id, llm_id, provider_name, fallback_profile_id,
    fallback_from_llm_id, fallback_reason, provider_code, requested_model, effective_model,
    reasoning_effort, stream, request_messages, prompt, system_prompt, is_subscription,
    user_id, started_at, created_at, updated_at, created_by, updated_by,
    status, response_text, reasoning, tool_calls, usage,
    input_tokens, output_tokens, total_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens, duration
)
SELECT $2::text::uuid, $3::text::uuid, c.deep_session_id, c.deep_submission_id, c.task_id, c.task_attempt_id,
    c.agent_run_id, c.conversation_round_id, c.process_run_id, c.media_generation_id, c.requester_user_id,
    c.correlation_ref, c.api_token_label, c.purpose, c.agent_id, c.llm_id, c.provider_name, c.fallback_profile_id,
    c.fallback_from_llm_id, c.fallback_reason, c.provider_code, c.requested_model, c.effective_model,
    c.reasoning_effort, c.stream, c.request_messages, c.prompt, c.system_prompt, c.is_subscription,
    $4, $5::text::timestamptz, $6::text::timestamptz, $6::text::timestamptz, $7, $7,
    'running', '', '', '[]'::jsonb, '{}'::jsonb, 0, 0, 0, 0, 0, 0, 0
FROM jsonb_populate_record(NULL::public.llm_calls, $1) AS c
