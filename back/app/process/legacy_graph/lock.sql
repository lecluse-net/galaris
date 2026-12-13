SELECT n.id, n.node_key, n.context, r.data, r.execution_state, r.data_revision, r.launcher_agent_id,
       r.launch_snapshot #> '{definition,graph}' AS graph, r.engine_metadata->'native' AS native,
       a.status, a.receipt, a.finished_at IS NOT NULL AS finished,
       r.launch_snapshot#>>'{retry_checkpoint,node_key}' AS resume_key,
       (r.launch_snapshot->'rest_then_work'='true'::jsonb AND r.work_id IS NULL
         AND r.requester_user_id IS NOT NULL AND r.launch_snapshot->'native_work_requester'=to_jsonb(r.requester_user_id)) IS TRUE AS work_tail,
       ARRAY(SELECT p.node_key FROM public.process_node_runs p
             WHERE p.run_id=r.id AND p.admission_order<n.admission_order
             ORDER BY p.admission_order FOR SHARE) AS prior,
       (r.status='cancelling' OR r.engine_metadata#>>'{native,status}'='cancelling'
        OR r.engine_metadata#>'{native,cancel_requested}'='true'::jsonb
        OR n.status='cancelling') IS TRUE AS stopping
FROM public.process_runs r
JOIN public.process_node_runs n ON n.run_id=r.id AND n.admission_order BETWEEN 1 AND 500
JOIN public.process_node_attempts a ON a.node_run_id=n.id
LEFT JOIN LATERAL (
    SELECT first.id,first.node_key FROM public.process_node_runs first
    WHERE first.run_id=r.id AND first.status='success' AND first.admission_order=n.admission_order-1
    FOR SHARE
) s ON true
WHERE r.id=$1 AND a.id=$2 AND r.deleted_at IS NULL AND r.engine_code='galaris'
  AND r.status IN ('running','cancelling') AND r.finished_at IS NULL
  AND r.parent_run_id IS NULL AND r.caller_node_attempt_id IS NULL
  AND NOT EXISTS (SELECT FROM public.process_runs child WHERE child.parent_run_id=r.id)
  AND r.engine_metadata#>>'{native,status}' IN ('running','cancelling')
  AND r.engine_metadata#>'{native,initialized}'='true'::jsonb
  AND r.engine_metadata#>'{native,schema}'='1'::jsonb
  AND r.engine_metadata#>'{native,frontier_sequence}'=to_jsonb(n.admission_order)
  AND (r.engine_metadata#>>'{native,lease_until}' IS NULL
       OR CASE WHEN pg_input_is_valid(r.engine_metadata#>>'{native,lease_until}','timestamptz')
          THEN (r.engine_metadata#>>'{native,lease_until}')::timestamptz <= clock_timestamp()
          ELSE false END)
  AND r.launch_snapshot#>>'{definition,graph,schema_version}'='galaris.bpmn/v2'
  AND (r.launch_snapshot#>>'{definition,graph,execution_agent_id}' IS NULL
       OR r.launch_snapshot#>'{definition,graph,execution_agent_id}'=to_jsonb(r.launcher_agent_id))
  AND a.work_id IS NULL AND a.child_run_id IS NULL
  AND n.status IN ('waiting','cancelling') AND n.finished_at IS NULL
  AND ((n.admission_order>1 AND s.id IS NOT NULL AND n.context->'token_predecessors'=jsonb_build_array(s.id))
    OR (n.admission_order=1 AND s.id IS NULL AND n.context->'token_predecessors'='[]'::jsonb
        AND r.launch_snapshot->>'http_dispatch_runtime'='rust'
        AND r.launch_snapshot#>>'{retry_checkpoint,node_key}'=n.node_key
        AND r.launch_snapshot#>>'{retry_checkpoint,source_run}'=r.launch_snapshot->>'http_retry_source'
        AND r.launch_snapshot#>'{retry_checkpoint,revision}'=r.launch_snapshot#>'{definition,revision}'
        AND r.launch_snapshot#>'{retry_checkpoint,data}'=n.context->'integration_baseline'
        AND r.launch_snapshot#>'{retry_checkpoint,results}'=n.context#>'{values,results}'))
  AND n.admission_order=1+(SELECT count(*) FROM public.process_node_runs other
                            WHERE other.run_id=r.id AND other.id<>n.id)
  AND NOT EXISTS (
      SELECT FROM public.process_node_runs p
      WHERE p.run_id=r.id AND p.id<>n.id AND (
          p.status<>'success' OR p.admission_order>=n.admission_order OR p.admission_order<1
          OR CASE WHEN p.admission_order=1 AND r.launch_snapshot#>>'{retry_checkpoint,node_key}' IS NULL
             THEN EXISTS (SELECT FROM public.process_node_attempts t WHERE t.node_run_id=p.id)
             ELSE NOT EXISTS (SELECT FROM public.process_node_attempts t
                  WHERE t.node_run_id=p.id AND t.status='completed' AND t.finished_at IS NOT NULL
                    AND t.receipt IS NOT NULL AND t.receipt=p.output
                    AND ((t.work_id IS NULL AND r.execution_state->'integrations' ? ('activity:'||p.id::text))
                      OR (r.launch_snapshot->'rest_then_work'='true'::jsonb AND p.context->>'native_work'=t.work_id::text
                        AND EXISTS (SELECT FROM public.work w WHERE w.id=t.work_id AND w.status='SUCCESS'
                          AND w.agent_id=r.launcher_agent_id AND w.requester_agent_id=r.launcher_agent_id
                          AND w.requester_user_id=r.requester_user_id AND w.data->'native_process_activity'='true'
                          AND w.data->>'process_run_id'=r.id::text AND w.data->>'process_node_run_id'=p.id::text)))
                    AND NOT EXISTS (SELECT FROM public.process_node_attempts extra WHERE extra.node_run_id=p.id AND extra.id<>t.id))
             END))
  AND NOT EXISTS (SELECT FROM public.process_node_attempts other WHERE other.node_run_id=n.id AND other.id<>a.id)
FOR UPDATE OF r,n,a
