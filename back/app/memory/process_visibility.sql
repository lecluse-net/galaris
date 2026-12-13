-- Recheck canonical ownership while a newer revision waits for Dream.
AND CASE m.managed_source_kind
    WHEN 'process_definition' THEN m.source_managed AND m.read_only AND EXISTS (
        SELECT FROM public.process_definitions d
        WHERE d.id=CASE WHEN pg_input_is_valid(m.metadata->>'process_definition_id','integer')
                        THEN (m.metadata->>'process_definition_id')::integer END
          AND m.managed_source_ref='process_definition:'||d.id::text
          AND d.agent_id=m.owner_agent_id AND d.code IS NULL AND d.deleted_at IS NULL
    )
    WHEN 'process_run' THEN m.source_managed AND m.read_only AND EXISTS (
        SELECT FROM public.process_runs r
        WHERE r.id=CASE WHEN pg_input_is_valid(m.metadata->>'process_run_id','uuid')
                        THEN (m.metadata->>'process_run_id')::uuid END
          AND m.managed_source_ref='process_run:'||r.id::text
          AND r.launcher_agent_id=m.owner_agent_id AND r.status='success'
          AND r.engine_code<>'galaris' AND r.deleted_at IS NULL
          AND r.output IS NOT NULL AND r.output<>'null'::jsonb
    )
    ELSE true
END
