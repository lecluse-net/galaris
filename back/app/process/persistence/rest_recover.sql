-- A committed send can only become uncertain. Never requeue it.
SELECT min(greatest(
    CASE WHEN a.status='started' AND pg_input_is_valid(a.receipt->>'lease_until','timestamptz')
        THEN (a.receipt->>'lease_until')::timestamptz END,
    CASE WHEN pg_input_is_valid(r.engine_metadata#>>'{native,lease_until}','timestamptz')
        THEN (r.engine_metadata#>>'{native,lease_until}')::timestamptz END))
FROM public.process_node_attempts a
JOIN public.process_node_runs n ON n.id=a.node_run_id
JOIN public.process_runs r ON r.id=n.run_id
WHERE ($1::uuid IS NULL OR r.id=$1)
  AND r.engine_code='galaris' AND r.deleted_at IS NULL
  AND r.status IN ('running','cancelling') AND n.status IN ('waiting','cancelling')
  AND n.context->'native_rest'=to_jsonb(a.id)
  AND n.context->>'rest_uncertain' IS DISTINCT FROM 'true'
  AND a.status IN ('rest_ready','started')
  AND (a.status='started' OR CASE WHEN pg_input_is_valid(r.engine_metadata#>>'{native,lease_until}','timestamptz')
      THEN (r.engine_metadata#>>'{native,lease_until}')::timestamptz > statement_timestamp() END)
