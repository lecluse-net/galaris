WITH candidates AS (
    SELECT a.id, flags.stopping
    FROM public.process_node_runs n
    JOIN public.process_runs r ON r.id = n.run_id
    JOIN public.process_node_attempts a ON a.node_run_id = n.id
    CROSS JOIN LATERAL (VALUES ((
        r.status = 'cancelling'
        OR r.engine_metadata #>> '{native,status}' = 'cancelling'
        OR r.engine_metadata #>> '{native,cancel_requested}' = 'true'
        OR n.status IN ('cancelling','cancelled')
    ) IS TRUE)) AS flags(stopping)
    WHERE ($1::uuid IS NULL OR r.id = $1)
      AND r.engine_code = 'galaris' AND r.deleted_at IS NULL
      AND r.status IN ('running','waiting','paused','cancelling')
      AND n.status IN ('waiting','cancelling','cancelled')
      AND a.status IN ('rest_ready','claiming')
      AND a.work_id IS NULL AND a.child_run_id IS NULL
      AND a.finished_at IS NULL AND a.error IS NULL
      AND NOT EXISTS (
          SELECT FROM public.process_node_attempts newer
          WHERE newer.node_run_id = n.id AND newer.number > a.number
      )
      AND jsonb_typeof(a.receipt->'request') = 'object'
      AND (
          (a.status = 'rest_ready'
           AND a.receipt - 'request' = '{}'::jsonb
           AND flags.stopping)
          OR (
              -- Only the Python pre-send claim has this exact shape. Never
              -- reset a tool authorization, broker receipt or unknown version.
              a.status = 'claiming'
              AND a.receipt - 'request' - 'worker_token' - 'lease_until' = '{}'::jsonb
              AND jsonb_typeof(a.receipt->'worker_token') = 'string'
              AND a.receipt->>'worker_token' ~ '^[0-9a-f]{32}$'
              AND CASE WHEN a.receipt->>'lease_until' ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}T.*(Z|[+-][0-9]{2}:[0-9]{2})$'
                       AND pg_input_is_valid(a.receipt->>'lease_until','timestamptz')
                   THEN (a.receipt->>'lease_until')::timestamptz <= statement_timestamp()
                   ELSE false END
              AND r.launch_snapshot #>> '{definition,graph,schema_version}' = 'galaris.bpmn/v2'
              AND coalesce(n.context->'body_path','[]'::jsonb) = '[]'::jsonb
              AND jsonb_path_exists(r.launch_snapshot #> '{definition,graph}',
                    '$.nodes[*] ? (@.id == $key && @.kind == "rest")', jsonb_build_object('key',n.node_key))
              AND r.engine_metadata #> '{native,initialized}' = 'true'::jsonb
              AND coalesce(r.engine_metadata #>> '{native,status}', '') IN ('running','cancelling')
              AND (r.engine_metadata #>> '{native,lease_until}' IS NULL
                   OR CASE WHEN pg_input_is_valid(r.engine_metadata #>> '{native,lease_until}', 'timestamptz')
                           THEN (r.engine_metadata #>> '{native,lease_until}')::timestamptz <= statement_timestamp()
                           ELSE false END)
          )
      )
    ORDER BY a.created_at, a.id
    LIMIT 16 FOR UPDATE OF r,n,a SKIP LOCKED
), recovered AS (
    UPDATE public.process_node_attempts a
    SET status = CASE WHEN c.stopping THEN 'cancelled' ELSE 'rest_ready' END,
        receipt = a.receipt - 'worker_token' - 'lease_until'
    FROM candidates c
    WHERE a.id = c.id
    RETURNING a.id
)
-- One snapshot also covers the next lease to recover. A started request
-- can only be settled after expiry, never dispatched again. A receipt can
-- arrive during a legacy run lease, which must also wake its projection.
SELECT (SELECT count(*) FROM recovered),
       min(greatest(
           CASE WHEN a.status IN ('claiming','started')
                     AND pg_input_is_valid(a.receipt->>'lease_until','timestamptz')
                THEN (a.receipt->>'lease_until')::timestamptz END,
           CASE WHEN pg_input_is_valid(r.engine_metadata#>>'{native,lease_until}','timestamptz')
                THEN (r.engine_metadata#>>'{native,lease_until}')::timestamptz END))
FROM public.process_node_attempts a JOIN public.process_node_runs n ON n.id=a.node_run_id
JOIN public.process_runs r ON r.id=n.run_id
WHERE ($1::uuid IS NULL OR r.id=$1)
  AND r.engine_code='galaris' AND r.deleted_at IS NULL
  AND r.status IN ('running','waiting','paused','cancelling')
  AND n.status IN ('waiting','cancelling','cancelled')
  AND a.work_id IS NULL AND a.child_run_id IS NULL
  AND ((a.status IN ('claiming','started') AND a.receipt ? 'lease_until')
       OR (a.status IN ('rest_ready','claiming','started','returned','completed','failed','cancelled')
           AND CASE WHEN pg_input_is_valid(r.engine_metadata#>>'{native,lease_until}','timestamptz')
                    THEN (r.engine_metadata#>>'{native,lease_until}')::timestamptz > statement_timestamp() END))
