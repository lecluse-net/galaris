-- Keep labels independent of arbitrary engine codes in historical rows.
WITH engines(engine) AS (VALUES ('galaris'::text), ('n8n')),
pending AS (
    SELECT r.engine_code, count(*) AS jobs, min(j.created_at) AS oldest
    FROM public.process_start_jobs j
    JOIN public.process_runs r ON r.id=j.run_id
    WHERE j.status='pending' AND r.deleted_at IS NULL
      AND r.engine_code IN (SELECT engine FROM engines)
    GROUP BY r.engine_code
), observations AS (
    SELECT engine_code, status, created_at,
           CASE WHEN pg_input_is_valid(engine_metadata->>'last_observed_at', 'timestamp with time zone')
                THEN (engine_metadata->>'last_observed_at')::timestamptz END AS last_seen
    FROM public.process_runs
    WHERE deleted_at IS NULL AND status IN ('running','waiting','unknown','cancelling')
      AND engine_code IN (SELECT engine FROM engines)
), active AS (
    -- PostgreSQL accepts infinity as a timestamp. It is not a recorded observation.
    SELECT engine_code, count(*) FILTER (WHERE status='unknown') AS uncertain,
           min(CASE WHEN isfinite(last_seen) THEN last_seen ELSE created_at END) AS observed
    FROM observations
    GROUP BY engine_code
)
SELECT e.engine,
       coalesce(p.jobs,0) AS pending,
       greatest(0,date_part('epoch',now()-p.oldest)) AS oldest_pending,
       coalesce(a.uncertain,0) AS uncertain,
       greatest(0,date_part('epoch',now()-a.observed)) AS oldest_observation
FROM engines e
LEFT JOIN pending p ON p.engine_code=e.engine
LEFT JOIN active a ON a.engine_code=e.engine
ORDER BY e.engine
