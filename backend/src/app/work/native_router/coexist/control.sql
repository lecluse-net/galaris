WITH selected AS (
    SELECT id, paused, status, lease_token IS NOT NULL AS leased,
           CASE WHEN jsonb_typeof(data)='object' THEN data ELSE '{}'::jsonb END AS metadata,
           CASE WHEN jsonb_typeof(data->'pause_reasons')='array'
                THEN data->'pause_reasons' ELSE '[]'::jsonb END AS reasons,
           plan
    FROM public.work WHERE id=ANY($1::uuid[]) AND deleted_at IS NULL
      AND status NOT IN ('SUCCESS','ERROR') AND (NOT $3 OR paused)
), controls AS (
    SELECT s.*,
      CASE WHEN $3 THEN '[]'::jsonb
           WHEN $2 THEN CASE WHEN reasons ? 'user' THEN reasons ELSE reasons || '["user"]'::jsonb END
           ELSE coalesce((
               SELECT jsonb_agg(reason ORDER BY pos)
               FROM jsonb_array_elements_text(reasons) WITH ORDINALITY AS r(reason,pos)
               WHERE reason <> 'user' AND reason NOT LIKE 'agent:%'
               AND NOT (reason='plan' AND s.plan IS NOT NULL AND EXISTS (
                   SELECT FROM public.work child WHERE child.parent_id=s.id AND child.id=ANY($1)
                   AND child.status IN ('SUCCESS','ERROR')
                   AND child.data->>'plan_step'=coalesce(s.plan->>'cursor','0')
               ))
           ),'[]'::jsonb)
      END AS desired
    FROM selected s
)
UPDATE public.work w
SET paused=c.desired<>'[]'::jsonb,
    data=CASE WHEN c.desired='[]'::jsonb THEN nullif(c.metadata-'pause_reasons','{}'::jsonb)
              ELSE jsonb_set(c.metadata,'{pause_reasons}',c.desired) END,
    status=CASE WHEN $2 AND c.leased AND c.status='EXEC' THEN 'DISPATCH'::workstatus ELSE c.status END,
    cancel_requested=w.cancel_requested OR ($2 AND c.leased),
    revision=w.revision+1, updated_at=clock_timestamp(), updated_by=$4
FROM controls c
WHERE c.id=w.id AND (c.reasons<>c.desired OR w.paused<>(c.desired<>'[]'::jsonb)
    OR ($2 AND c.leased AND (NOT w.cancel_requested OR c.status='EXEC')))
RETURNING w.id
