-- Resumed attempts carry a cumulative checkpoint. The latest one for each
-- runtime is authoritative, even before the next attempt has been claimed.
WITH latest AS (
  SELECT DISTINCT ON (a.work_id,a.data#>>'{agent_checkpoint,driver_code}',
                      a.data#>>'{agent_checkpoint,runtime_run_id}')
         a.work_id,a.id,a.attempt_number
  FROM public.work_attempts a
  JOIN public.work w ON w.id=a.work_id AND w.deleted_at IS NULL
  JOIN public.agents owner ON owner.id=w.agent_id AND owner.deleted_at IS NULL
  WHERE a.work_id=ANY($1) AND ($2 OR owner.user_id=$3)
    AND a.data#>>'{agent_checkpoint,runtime_run_id}' IS NOT NULL
    AND EXISTS (SELECT FROM public.work_amendments m
                WHERE m.work_id=a.work_id AND m.applied_at>=a.started_at)
  ORDER BY a.work_id,a.data#>>'{agent_checkpoint,driver_code}',
           a.data#>>'{agent_checkpoint,runtime_run_id}',a.attempt_number DESC
), ranked AS (
  SELECT *,row_number() OVER (PARTITION BY work_id ORDER BY attempt_number DESC) AS position
  FROM latest
)
SELECT r.work_id,r.id AS attempt_id,a.data#>>'{agent_checkpoint,runtime_run_id}' AS runtime,
       entry.number-1 AS effect_index,entry.effect
FROM ranked r
JOIN public.work_attempts a ON a.id=r.id
CROSS JOIN LATERAL (
    SELECT effect,number
    FROM jsonb_array_elements(CASE WHEN jsonb_typeof(a.data#>'{agent_checkpoint,data,effects}')='array'
        THEN a.data#>'{agent_checkpoint,data,effects}' ELSE '[]' END)
        WITH ORDINALITY AS effects(effect,number)
    WHERE effect->>'status' IN ('completed','error_reported','failed')
        AND jsonb_typeof(effect->'tool_name')='string' AND effect->>'tool_name'<>''
    ORDER BY number DESC LIMIT 40
) entry
WHERE r.position<=4 AND a.data#>>'{agent_checkpoint,driver_code}' IN ('internal','claude_embedded')
  AND COALESCE(a.data#>'{agent_checkpoint,schema_version}','1'::jsonb)='1'::jsonb
  AND a.data#>>'{agent_checkpoint,status}'<>'' AND a.data#>>'{agent_checkpoint,runtime_run_id}'<>''
ORDER BY r.work_id,r.position DESC,entry.number
