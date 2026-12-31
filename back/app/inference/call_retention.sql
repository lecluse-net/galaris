-- An explicit archive has no age
-- requirement, but also needs proof that the logical inference has closed.
, protected_work AS (
    WITH RECURSIVE live AS (
        SELECT id, parent_id, source_work_id FROM public.work
        WHERE deleted_at IS NULL AND status NOT IN ('SUCCESS','ERROR')
        UNION
        SELECT w.id, w.parent_id, w.source_work_id
        FROM public.work w JOIN live l
          ON w.id = l.parent_id OR w.id = l.source_work_id
          OR w.parent_id = l.id OR w.source_work_id = l.id
        WHERE w.deleted_at IS NULL
    )
    SELECT id FROM live
), classified AS NOT MATERIALIZED (
    SELECT c.id, c.xmin AS version, c.completed_at, CASE
      WHEN parent.attempt IS NOT NULL AND NOT EXISTS (
          SELECT FROM public.llm_inference_attempts a
          JOIN public.llm_inferences i ON i.id = a.inference_id
          WHERE a.id = parent.attempt
            AND a.status IN ('completed','failed','stopped','paused','interrupted')
            AND a.completed_at IS NOT NULL AND a.final_sequence IS NOT NULL AND a.result IS NOT NULL
            AND CASE WHEN policy.cutoff IS NULL THEN i.status IN ('completed','failed','stopped')
                     ELSE a.completed_at < policy.cutoff END
      ) THEN 'inference'
      WHEN c.status NOT IN ('completed','error','cancelled')
        AND NOT (c.status='failed' AND trace.file_backed) THEN 'active'
      WHEN c.completed_at IS NULL OR (policy.cutoff IS NOT NULL AND
          (c.completed_at >= policy.cutoff OR c.updated_at IS NULL OR c.updated_at >= policy.cutoff)) THEN 'recent'
      WHEN c.conversation_round_id IS NOT NULL AND NOT EXISTS (
          SELECT FROM public.conversation_rounds r WHERE r.id = c.conversation_round_id
          AND r.status IN ('SUCCEEDED','SUPERSEDED','ERROR_RESOLVED','CANCELLED','COMPLETED','INTERRUPTED','FAILED')
          AND r.finished_at IS NOT NULL AND r.delivery_state IN ('DELIVERED','SKIPPED')
          AND NOT EXISTS (SELECT FROM public.conversation_work_links l WHERE l.round_id = r.id
              AND (l.notification_state NOT IN ('DELIVERED','SKIPPED')
                   OR l.work_id IN (SELECT id FROM protected_work)))
          AND NOT EXISTS (SELECT FROM public.conversation_process_links l WHERE l.round_id = r.id
              AND l.notification_state NOT IN ('DELIVERED','SKIPPED'))
      ) THEN 'conversation'
      WHEN c.process_run_id IS NOT NULL AND NOT EXISTS (
          SELECT FROM public.process_runs p WHERE p.id = c.process_run_id AND p.deleted_at IS NULL
          AND p.status IN ('success','error','cancelled') AND p.finished_at IS NOT NULL
          AND (p.await_work_id IS NULL OR p.await_resolved_at IS NOT NULL)
          AND (p.work_id IS NULL OR p.work_id NOT IN (SELECT id FROM protected_work))
          AND NOT EXISTS (SELECT FROM public.conversation_process_links l WHERE l.process_run_id = p.id
              AND l.notification_state NOT IN ('DELIVERED','SKIPPED'))
      ) THEN 'process'
      WHEN c.work_id IN (SELECT id FROM protected_work) THEN 'work'
      ELSE 'eligible' END AS reason
    FROM supervisable_calls s JOIN public.llm_calls c ON c.id = s.id
    CROSS JOIN policy
    -- The gateway owns its provider permit independently. Clearance still
    -- depends on settlement of the exact attempt that authorized the call.
    CROSS JOIN LATERAL (
        SELECT coalesce(c.inference_attempt_id, (
            SELECT CASE WHEN pg_input_is_valid(e.payload#>>'{request,gateway_attempt}', 'uuid')
                        THEN (e.payload#>>'{request,gateway_attempt}')::uuid END
            FROM public.llm_call_events e
            WHERE c.agent_run_id IS NOT NULL AND e.call_id=c.id AND e.sequence=1
              AND e.inference_id IS NULL AND e.payload->'request' ? 'run_file'
              AND e.payload#>>'{producer,parent,call_id}'=c.agent_run_id::text
              AND e.payload#>'{producer,parent,attempt_id}'=e.payload#>'{request,gateway_attempt}'
        )) AS attempt
    ) parent
    CROSS JOIN LATERAL (
        SELECT EXISTS (
            SELECT FROM public.llm_inference_attempts a
            JOIN public.llm_inferences i ON i.id=a.inference_id
            WHERE a.id=parent.attempt AND i.request ? 'run_file'
        ) OR (c.inference_attempt_id IS NULL
          AND c.purpose IN ('image.generation','audio.transcription')
          AND EXISTS (SELECT FROM public.llm_call_events e
            WHERE e.call_id=c.id AND e.sequence=1 AND e.inference_id IS NULL
              AND e.payload->'request' ? 'media_trace')) AS file_backed
    ) trace
    WHERE policy.cutoff IS NULL OR c.system_prompt <> '' OR c.raw_response <> '' OR c.response_text <> ''
       OR c.reasoning <> '' OR c.request_messages <> '[]'::jsonb
       OR (c.usage->>'trace_retention' IS DISTINCT FROM 'expired'
           AND (c.prompt <> '' OR c.tool_calls <> '[]'::jsonb OR trace.file_backed))
)
