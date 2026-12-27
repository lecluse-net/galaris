FROM public.process_node_runs n
JOIN public.process_runs r ON r.id=n.run_id
JOIN public.process_node_attempts a ON a.node_run_id=n.id
WHERE n.status IN ('waiting','cancelling') AND r.engine_code='galaris'
  AND r.status IN ('running','cancelling') AND r.deleted_at IS NULL AND r.finished_at IS NULL
  AND a.work_id IS NULL AND a.child_run_id IS NULL
  AND (a.status IN ('rest_ready','returned','completed','failed','cancelled')
       OR (a.status='started' AND CASE WHEN pg_input_is_valid(a.receipt->>'lease_until','timestamptz')
          THEN (a.receipt->>'lease_until')::timestamptz<=statement_timestamp() ELSE false END))
  AND r.engine_metadata#>>'{native,status}' IN ('running','cancelling')
  AND r.engine_metadata#>'{native,initialized}'='true'::jsonb
  AND (r.engine_metadata#>>'{native,lease_until}' IS NULL
       OR CASE WHEN pg_input_is_valid(r.engine_metadata#>>'{native,lease_until}','timestamptz')
          THEN (r.engine_metadata#>>'{native,lease_until}')::timestamptz<=statement_timestamp() ELSE false END)
  AND r.launch_snapshot#>>'{definition,graph,schema_version}'='galaris.bpmn/v2'
  AND (CASE WHEN n.context ? 'native_rest' THEN
      n.context->'native_rest'=to_jsonb(a.id)
      AND a.status IN ('rest_ready','started')
      AND n.context->>'rest_uncertain' IS DISTINCT FROM 'true'
      ELSE jsonb_path_exists(r.launch_snapshot #> '{definition,graph}',
      '$.nodes[*] ? (@.id == $key && @.kind == "rest")',jsonb_build_object('key',n.node_key)) END)
  AND NOT EXISTS (SELECT FROM public.process_node_attempts newer WHERE newer.node_run_id=n.id AND newer.number>a.number)
  AND (coalesce(r.engine_metadata#>>'{native,paused}','false')='false'
      OR r.engine_metadata#>>'{native,step_pending}'='true'
      OR r.status='cancelling' OR r.engine_metadata#>>'{native,cancel_requested}'='true'
       OR n.status='cancelling' OR a.status='started')
  AND CASE WHEN r.launch_snapshot->'native_import'='true'::jsonb AND r.status='running'
      THEN jsonb_array_length(r.launch_snapshot->'files') <=
         coalesce((r.engine_metadata#>>'{native,imported}')::bigint,0)
      ELSE true END
