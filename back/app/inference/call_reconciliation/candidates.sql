SELECT c.id FROM public.llm_calls c
LEFT JOIN public.work w ON w.id=c.work_id
LEFT JOIN public.deep_submissions d ON d.id=c.deep_submission_id
WHERE c.status='running' AND c.inference_attempt_id IS NULL
  AND (w.deleted_at IS NOT NULL OR (w.status IN ('SUCCESS','ERROR') AND c.purpose='agent.exec')
       OR ((d.state IN ('completed','failed','interrupted','cancelled','steered')
            OR c.updated_at<=transaction_timestamp()-make_interval(secs=>$1::int))
           AND NOT EXISTS (SELECT FROM public.llm_provider_permits p
                           WHERE p.call_id=c.id AND p.expires_at>clock_timestamp())))
  -- The inference worker closes its own physical calls and writes their result
  -- events. Do not steal a detached Rust journal or a legacy direct HTTP call.
  AND NOT EXISTS (
      SELECT FROM public.llm_call_events e WHERE e.call_id=c.id
      AND (e.inference_id IS NOT NULL OR e.payload->>'runtime'='rust'
           OR (e.sequence=0 AND e.payload->>'kind'='request' AND c.requester_user_id IS NOT NULL
               AND c.agent_run_id IS NULL AND c.agent_id IS NULL AND c.correlation_ref IS NULL
               AND c.work_id IS NULL AND c.work_attempt_id IS NULL AND c.process_run_id IS NULL
               AND c.conversation_round_id IS NULL AND c.media_generation_id IS NULL
               AND c.deep_session_id IS NULL AND c.deep_submission_id IS NULL))
  )
ORDER BY c.updated_at,c.id LIMIT 500 FOR UPDATE OF c SKIP LOCKED
