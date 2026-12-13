SELECT r.id,d.id,'result_of','process.result_membership',1.0::float8,false,
       '{"managed_projection":true}'::jsonb
FROM public.process_runs p
JOIN public.process_definitions def ON def.id=p.process_id AND def.agent_id=p.launcher_agent_id
JOIN public.memory_items r ON r.managed_source_ref='process_run:'||p.id::text
    AND r.managed_source_kind='process_run' AND r.owner_agent_id=p.launcher_agent_id
JOIN public.memory_items d ON d.managed_source_ref='process_definition:'||def.id::text
    AND d.managed_source_kind='process_definition' AND d.owner_agent_id=def.agent_id
WHERE p.status='success' AND p.deleted_at IS NULL AND p.engine_code<>'galaris'
  AND p.output IS NOT NULL AND p.output<>'null'::jsonb
  AND def.deleted_at IS NULL AND def.code IS NULL
  AND r.source_managed AND r.read_only AND r.deleted_at IS NULL
  AND d.source_managed AND d.read_only AND d.deleted_at IS NULL
  AND ($3::uuid IS NULL OR $3 IN (r.id,d.id))
