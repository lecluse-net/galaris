-- A plan shares progress across its own tree. Do not follow delegation,
-- replacement, or cross-agent links when resolving a leaf's root.
WITH RECURSIVE ancestors AS (
    SELECT id,parent_id,agent_id FROM public.work
    WHERE id=$1 AND deleted_at IS NULL AND source_work_id IS NULL
      AND data->'delegated' IS DISTINCT FROM 'true'::jsonb
    UNION
    SELECT p.id,p.parent_id,p.agent_id FROM ancestors a
    JOIN public.work p ON p.id=a.parent_id AND p.agent_id=a.agent_id
    WHERE p.deleted_at IS NULL AND p.source_work_id IS NULL
      AND p.data->'delegated' IS DISTINCT FROM 'true'::jsonb
), root AS (
    SELECT w.id,w.agent_id,w.status,w.plan,w.data
    FROM ancestors a JOIN public.work w ON w.id=a.id
    WHERE a.parent_id IS NULL AND jsonb_typeof(w.plan->'steps')='array'
      AND w.plan->'steps'<>'[]'::jsonb
), steps AS (
    SELECT s.item FROM root r CROSS JOIN LATERAL jsonb_array_elements(r.plan->'steps') s(item)
    UNION ALL
    SELECT s.item FROM steps p CROSS JOIN LATERAL jsonb_array_elements(
        CASE WHEN jsonb_typeof(p.item->'steps')='array' THEN p.item->'steps' ELSE '[]' END
    ) s(item)
), tree AS (
    SELECT id,agent_id,plan,true AS current_path FROM root
    UNION ALL
    SELECT c.id,c.agent_id,c.plan,t.current_path AND c.data->'plan_step'=t.plan->'cursor'
    FROM tree t JOIN public.work c ON c.parent_id=t.id AND c.agent_id=t.agent_id
    WHERE c.deleted_at IS NULL AND c.source_work_id IS NULL
      AND c.data->'delegated' IS DISTINCT FROM 'true'::jsonb
      AND jsonb_typeof(c.data->'plan_step')='number'
      AND jsonb_typeof(t.plan->'steps')='array'
), stats AS (
    SELECT count(*) FILTER (WHERE NOT grouped AND status='SUCCESS' AND NOT blocked) AS done,
        coalesce(sum(CASE WHEN grouped AND plan->'collection' IS NOT NULL
            AND plan#>>'{inventory,item_count}' ~ '^[0-9]+$'
            AND pg_input_is_valid(plan#>>'{inventory,item_count}','bigint')
            THEN (plan#>>'{inventory,item_count}')::bigint ELSE 0 END),0) AS extra,
        (array_agg(label ORDER BY current_path DESC NULLS LAST, created_at DESC,id)
            FILTER (WHERE NOT grouped AND status IN ('CREATE','DISPATCH','EXEC')
                AND (NOT paused OR current_path)))[1] AS running,
        (array_agg(label ORDER BY step DESC,created_at DESC,id)
            FILTER (WHERE NOT grouped AND status='ERROR' AND NOT skipped))[1] AS failed
    FROM (
        SELECT t.id,t.plan,t.current_path,c.status,c.paused,c.created_at,c.label,
            coalesce(jsonb_typeof(t.plan->'steps')='array',false) AND t.plan->'steps'<>'[]'::jsonb AS grouped,
            c.data->'plan_step' AS step,c.data->'plan_skipped' IS NOT DISTINCT FROM 'true'::jsonb AS skipped,
            jsonb_typeof(c.data->'objective_blocker')='string'
                AND nullif(btrim(c.data->>'objective_blocker'),'') IS NOT NULL AS blocked
        FROM tree t JOIN public.work c ON c.id=t.id WHERE c.parent_id IS NOT NULL
    ) nodes
)
SELECT jsonb_build_object('root_id',r.id,'status',r.status,
    'objective',CASE WHEN jsonb_typeof(r.plan#>'{brief,objective}')='string'
        THEN nullif(btrim(r.plan#>>'{brief,objective}'),'') END,
    'done',s.done,'total',s.extra+(SELECT count(*) FROM steps
        WHERE jsonb_typeof(item->'steps') IS DISTINCT FROM 'array' OR item->'steps'='[]'::jsonb),
    'current',CASE
        WHEN s.running IS NOT NULL THEN s.running
        WHEN r.status='SUCCESS' AND (jsonb_typeof(r.data->'objective_blocker') IS DISTINCT FROM 'string'
            OR nullif(btrim(r.data->>'objective_blocker'),'') IS NULL)
            THEN CASE WHEN r.data->>'language'='fr' THEN 'Terminé' ELSE 'Completed' END
        WHEN r.status='ERROR' THEN CASE WHEN r.data->>'language'='fr'
            THEN 'Échec'||coalesce(' : '||failure,'') ELSE 'Failed'||coalesce(': '||failure,'') END
    END)
FROM root r CROSS JOIN stats s
CROSS JOIN LATERAL (SELECT coalesce(s.failed,
    nullif(btrim(r.data#>>'{blocked_recovery,terminal_blocked_label}'),''),
    nullif(btrim(r.data#>>'{blocked_recovery,blocked_label}'),'')) AS failure) label
