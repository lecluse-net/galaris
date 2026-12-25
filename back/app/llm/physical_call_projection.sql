SELECT c.id, c.inference_attempt_id, c.api_token_label, c.requester_user_id,
       c.work_id, c.work_attempt_id,
       c.agent_run_id, c.conversation_round_id, c.deep_session_id, c.deep_submission_id,
       deep.room_id AS deep_room_id, c.process_run_id, c.correlation_ref,
       CASE WHEN c.work_id IS NULL AND round.id IS NOT NULL AND (c.purpose IS NULL OR c.purpose = 'agent.exec')
              THEN CASE WHEN round.voice_session_id IS NULL THEN 'conversation.text' ELSE 'conversation.audio' END
            ELSE c.purpose END AS purpose,
       c.agent_id, c.llm_id, c.fallback_profile_id, c.fallback_from_llm_id, c.fallback_reason,
       w.label AS work_label, w.status::text AS work_status,
       CASE WHEN a.id IS NOT NULL THEN concat(a.first_name, ' ', a.last_name) END AS agent_name,
       a.code AS agent_code,
       p.label AS process_label, c.provider_name,
       CASE c.provider_code WHEN 'openai-codex' THEN 'openai-chatgpt' ELSE c.provider_code END AS provider_code,
       c.requested_model,
       c.effective_model, c.reasoning_effort, c.status, c.stream, c.request_messages,
       CASE WHEN c.purpose = 'agent.exec' AND c.usage->>'trace_retention' IS DISTINCT FROM 'expired'
              THEN w.objective END AS task_objective,
       c.prompt, c.system_prompt, c.response_text, c.reasoning, c.tool_calls, c.raw_response,
       c.finish_reason, c.usage, c.input_tokens, c.output_tokens, c.total_tokens,
       c.cache_read_tokens, c.cache_write_tokens, c.reasoning_tokens, c.cost, c.inference_cost,
       c.cost_estimated, c.upstream_request_id, c.error,
       c.started_at, c.first_token_at, c.completed_at, c.duration, c.created_at, c.updated_at
FROM visible
JOIN public.llm_calls c ON c.id = visible.id
LEFT JOIN public.work w ON w.id = c.work_id AND w.deleted_at IS NULL
LEFT JOIN public.agents a ON a.id = c.agent_id AND a.deleted_at IS NULL
LEFT JOIN public.deep_sessions deep ON deep.id = c.deep_session_id
LEFT JOIN public.conversation_rounds round ON round.id = c.conversation_round_id
LEFT JOIN public.process_runs run ON run.id = c.process_run_id AND run.deleted_at IS NULL
LEFT JOIN public.process_definitions p ON p.id = run.process_id AND p.deleted_at IS NULL
