/* principals */, tree AS (
    -- Traverse independently of grants: a readable grandchild can have a
    -- private parent. UNION also bounds traversal of malformed cyclic links.
    WITH RECURSIVE descendants(id) AS (
        SELECT $1::uuid
        UNION
        SELECT r.id FROM public.process_runs r JOIN descendants p ON p.id=r.parent_run_id
        WHERE r.deleted_at IS NULL
    )
    SELECT id FROM descendants
), visible AS (
    SELECT r.id, r.parent_run_id, r.caller_node_attempt_id
    FROM tree JOIN public.process_runs r ON r.id=tree.id
    LEFT JOIN public.process_definitions d ON d.id=r.process_id
    /* sharing */
    CROSS JOIN LATERAL (/* delegation */) permission
    WHERE (d.deleted_at IS NULL AND d.code IS NOT NULL AND /* native acl */)
       OR ($4 IS NOT NULL AND permission.unambiguous AND permission.delegated)
), nodes AS (
    SELECT id, node_key, extract(epoch FROM coalesce(finished_at,now())-started_at) AS elapsed
    FROM public.process_node_runs WHERE run_id=$1
), attempts AS (
    SELECT a.id, n.id AS occurrence, n.node_key, a.work_id
    FROM nodes n JOIN public.process_node_attempts a ON a.node_run_id=n.id
), linked AS (
    -- Attribute nested costs to a caller only through a fully visible path.
    WITH RECURSIVE callers(id, occurrence) AS (
        SELECT v.id,a.occurrence FROM visible v JOIN attempts a ON a.id=v.caller_node_attempt_id
        WHERE v.parent_run_id=$1 AND v.id<>$1
        UNION
        SELECT v.id,p.occurrence FROM visible v JOIN callers p ON p.id=v.parent_run_id
        WHERE v.id<>$1
    )
    SELECT id,occurrence FROM callers
), calls AS (
    -- Accounting retains physical calls even after soft deletion.
    SELECT l.process_run_id=$1 AS direct, l.work_id, l.correlation_ref,
           l.cost, l.inference_cost, l.duration, l.total_tokens, l.cost_estimated,
           linked.occurrence AS caller
    FROM visible v JOIN public.llm_calls l ON l.process_run_id=v.id
    LEFT JOIN linked ON linked.id=v.id
), attributed AS (
    SELECT c.*,coalesce(w.occurrence,m.occurrence,c.caller) AS occurrence
    FROM calls c
    LEFT JOIN (SELECT DISTINCT ON (work_id) work_id,occurrence FROM attempts
               WHERE work_id IS NOT NULL ORDER BY work_id,id) w ON c.direct AND w.work_id=c.work_id
    LEFT JOIN attempts m ON c.direct AND m.work_id IS NULL
                         AND c.correlation_ref='process-attempt:'||m.id::text
), buckets AS (
    SELECT group_key.kind,group_key.key,c.cost,c.inference_cost,c.duration,c.total_tokens,c.cost_estimated
    FROM attributed c CROSS JOIN LATERAL (VALUES
        ('inclusive','run'), ('direct', CASE WHEN c.direct THEN 'run' END),
        ('work', CASE WHEN c.direct THEN c.work_id::text END),
        ('own', CASE WHEN c.direct THEN c.occurrence::text END),
        ('all', c.occurrence::text)
    ) group_key(kind,key)
    WHERE group_key.key IS NOT NULL
    UNION ALL
    SELECT 'node',a.node_key,c.cost,c.inference_cost,c.duration,c.total_tokens,c.cost_estimated
    FROM attempts a JOIN calls c ON c.direct AND a.work_id=c.work_id
    UNION ALL
    SELECT 'node',a.node_key,c.cost,c.inference_cost,c.duration,c.total_tokens,c.cost_estimated
    FROM attempts a JOIN calls c ON c.direct AND a.work_id IS NULL
        AND c.correlation_ref='process-attempt:'||a.id::text
), totals AS (
    SELECT kind,key,jsonb_build_object(
        'calls',count(*),'cost',sum(cost),'inference_cost',sum(inference_cost),
        'llm_duration_seconds',sum(duration),'tokens',sum(total_tokens),
        'estimated_calls',count(*) FILTER (WHERE cost_estimated)
    ) AS amount
    FROM buckets GROUP BY kind,key
), durations AS (
    SELECT node_key,sum(elapsed) AS duration FROM nodes GROUP BY node_key
), empty_amount AS (
    SELECT jsonb_build_object('calls',0,'cost',null,'inference_cost',null,
        'llm_duration_seconds',null,'tokens',null,'estimated_calls',0) AS amount
), node_amounts AS (
    SELECT d.node_key,coalesce(t.amount,empty.amount)
           || CASE WHEN d.duration IS NOT NULL THEN jsonb_build_object('duration_seconds',d.duration)
                   ELSE '{}'::jsonb END AS amount
    FROM durations d CROSS JOIN empty_amount empty
    LEFT JOIN totals t ON t.kind='node' AND t.key=d.node_key
    WHERE d.duration IS NOT NULL OR t.key IS NOT NULL
       OR EXISTS (SELECT FROM attempts a WHERE a.node_key=d.node_key AND a.work_id IS NOT NULL)
)
SELECT jsonb_build_object(
    'direct',coalesce((SELECT amount FROM totals WHERE kind='direct'),empty.amount),
    'inclusive',coalesce((SELECT amount FROM totals WHERE kind='inclusive'),empty.amount),
    'partial',(SELECT count(*) FROM tree)<>(SELECT count(*) FROM visible) OR EXISTS (
        SELECT FROM attempts a WHERE a.work_id IS NOT NULL AND NOT EXISTS (
            SELECT FROM totals t WHERE t.kind='work' AND t.key=a.work_id::text
        )
    ),
    'nodes',coalesce((SELECT jsonb_object_agg(node_key,amount) FROM node_amounts),'{}'),
    'work_items',coalesce((SELECT jsonb_object_agg(key,amount) FROM totals WHERE kind='work'),'{}'),
    'occurrences',coalesce((
        SELECT jsonb_object_agg(n.id,jsonb_build_object(
            'node_key',n.node_key,'direct',coalesce(own.amount,empty.amount),'inclusive',coalesce(incl.amount,empty.amount),
            'duration_seconds',CASE WHEN n.elapsed IS NOT NULL THEN greatest(0,n.elapsed) END
        ))
        FROM nodes n
        LEFT JOIN totals own ON own.kind='own' AND own.key=n.id::text
        LEFT JOIN totals incl ON incl.kind='all' AND incl.key=n.id::text
    ),'{}'),
    'currency','USD','calculated_at',now()
)
FROM empty_amount empty
