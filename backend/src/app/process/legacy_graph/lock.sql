SELECT n.id, n.node_key, n.context, r.data, r.execution_state, r.data_revision, r.launcher_agent_id,
       r.launch_snapshot #> '{definition,graph}' AS graph, r.engine_metadata->'native' AS native,
       a.status, a.receipt, a.finished_at IS NOT NULL AS finished,
       s.node_key AS start_key,
       (r.status='cancelling' OR r.engine_metadata#>>'{native,status}'='cancelling'
        OR r.engine_metadata#>'{native,cancel_requested}'='true'::jsonb
        OR n.status='cancelling') IS TRUE AS stopping
FROM public.process_runs r
JOIN public.process_node_runs n ON n.run_id=r.id AND n.admission_order=2
JOIN public.process_node_attempts a ON a.node_run_id=n.id
JOIN public.process_node_runs s ON s.run_id=r.id AND s.status='success' AND s.admission_order=1
WHERE r.id=$1 AND a.id=$2 AND r.deleted_at IS NULL AND r.engine_code='galaris'
  AND r.status IN ('running','cancelling') AND r.finished_at IS NULL
  AND r.parent_run_id IS NULL AND r.caller_node_attempt_id IS NULL
  AND NOT EXISTS (SELECT FROM public.process_runs child WHERE child.parent_run_id=r.id)
  AND r.engine_metadata#>>'{native,status}' IN ('running','cancelling')
  AND r.engine_metadata#>'{native,initialized}'='true'::jsonb
  AND r.engine_metadata#>'{native,schema}'='1'::jsonb
  AND r.engine_metadata#>'{native,frontier_sequence}'='2'::jsonb
  AND (r.engine_metadata#>>'{native,lease_until}' IS NULL
       OR CASE WHEN pg_input_is_valid(r.engine_metadata#>>'{native,lease_until}','timestamptz')
          THEN (r.engine_metadata#>>'{native,lease_until}')::timestamptz <= clock_timestamp()
          ELSE false END)
  AND r.launch_snapshot#>>'{definition,graph,schema_version}'='galaris.bpmn/v2'
  AND (r.launch_snapshot#>>'{definition,graph,execution_agent_id}' IS NULL
       OR r.launch_snapshot#>'{definition,graph,execution_agent_id}'=to_jsonb(r.launcher_agent_id))
  AND a.work_id IS NULL AND a.child_run_id IS NULL
  AND n.status IN ('waiting','cancelling') AND n.finished_at IS NULL
  AND n.context->'token_predecessors'=jsonb_build_array(s.id)
  AND NOT EXISTS (SELECT FROM public.process_node_runs other
                  WHERE other.run_id=r.id AND other.id NOT IN (s.id,n.id))
  AND NOT EXISTS (SELECT FROM public.process_node_attempts other
                  WHERE other.node_run_id IN (s.id,n.id) AND other.id<>a.id)
FOR UPDATE OF r,n,a FOR SHARE OF s
