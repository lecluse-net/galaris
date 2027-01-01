/* principals */,
tree(id) AS (
    SELECT r.id FROM public.process_runs r
    WHERE r.id=$1 AND r.engine_code='galaris' AND r.deleted_at IS NULL
    UNION
    SELECT child.id FROM public.process_runs child JOIN tree ON child.parent_run_id=tree.id
    WHERE child.deleted_at IS NULL
),
visible AS (
    SELECT r.id,r.parent_run_id,r.caller_node_attempt_id
    FROM tree JOIN public.process_runs r ON r.id=tree.id
    LEFT JOIN public.process_definitions d ON d.id=r.process_id
    /* sharing */
    WHERE $6::integer[] IS NULL OR r.launcher_agent_id=ANY($6)
      OR (d.deleted_at IS NULL AND /* native acl */)
) /* end scope */,
nodes AS (
    SELECT id,node_key,extract(epoch FROM coalesce(finished_at,$7::timestamptz)-started_at)::float8 AS duration
    FROM public.process_node_runs WHERE run_id=$1
),
attempts AS (
    SELECT a.id,a.work_id,n.id AS node,n.node_key
    FROM nodes n JOIN public.process_node_attempts a ON a.node_run_id=n.id
),
-- A hidden intermediate run must not expose the link between a visible
-- descendant and a specific occurrence of the parent.
linked(id,node) AS (
    SELECT v.id,a.node FROM visible v JOIN attempts a ON a.id=v.caller_node_attempt_id WHERE v.parent_run_id=$1
    UNION
    SELECT v.id,linked.node FROM visible v JOIN linked ON linked.id=v.parent_run_id WHERE v.id<>$1
),
charges AS (
    SELECT row_number() OVER (ORDER BY l.run_id,l.work_id,l.correlation_ref) AS id,l.run_id AS process_run_id,l.work_id,l.cost,l.inference_cost,l.duration,l.total_tokens,l.calls,l.estimated_calls,
           coalesce(linked.node,local.node) AS node
    FROM visible v JOIN /* consumption */ ON l.run_id=v.id
    LEFT JOIN linked ON linked.id=v.id AND v.id<>$1
    LEFT JOIN LATERAL (
        SELECT a.node FROM attempts a WHERE v.id=$1 AND (
            l.work_id=a.work_id OR (a.work_id IS NULL AND l.correlation_ref='process-attempt:'||a.id::text))
        ORDER BY a.work_id NULLS LAST,a.id LIMIT 1
    ) local ON true
),
buckets(kind,entry,charge) AS (
    SELECT 'inclusive','',id FROM charges UNION ALL
    SELECT 'direct','',id FROM charges WHERE process_run_id=$1 UNION ALL
    SELECT 'work',work_id::text,id FROM charges WHERE process_run_id=$1 AND work_id IS NOT NULL UNION ALL
    SELECT 'own',node::text,id FROM charges WHERE process_run_id=$1 AND node IS NOT NULL UNION ALL
    SELECT 'all',node::text,id FROM charges WHERE node IS NOT NULL UNION ALL
    SELECT 'activity',n.node_key,c.id FROM charges c JOIN nodes n ON c.node=n.id WHERE c.process_run_id=$1
),
totals AS (
    SELECT kind,entry,jsonb_build_object(
        'calls',sum(c.calls),'cost',sum(cost ORDER BY c.id),'inference_cost',sum(inference_cost ORDER BY c.id),
        'llm_duration_seconds',sum(duration ORDER BY c.id),'tokens',sum(total_tokens),
        'estimated_calls',sum(c.estimated_calls)) AS receipt
    FROM buckets g JOIN charges c ON c.id=g.charge GROUP BY kind,entry
),
empty_summary(value) AS (
    SELECT '{"calls":0,"cost":null,"inference_cost":null,"llm_duration_seconds":null,"tokens":null,"estimated_calls":0}'::jsonb
),
by_key AS (
    SELECT node_key,sum(duration ORDER BY id) AS duration FROM nodes n
    WHERE duration IS NOT NULL OR EXISTS (SELECT FROM attempts a WHERE a.node=n.id AND a.work_id IS NOT NULL)
       OR EXISTS (SELECT FROM charges c WHERE c.node=n.id AND c.process_run_id=$1)
    GROUP BY node_key
)
SELECT jsonb_build_object(
  'direct',coalesce((SELECT receipt FROM totals WHERE kind='direct'),e.value),
  'inclusive',coalesce((SELECT receipt FROM totals WHERE kind='inclusive'),e.value),
  'currency','USD',
  'partial',(SELECT count(*) FROM tree)<>(SELECT count(*) FROM visible)
      OR EXISTS(SELECT FROM attempts a WHERE work_id IS NOT NULL AND NOT EXISTS (
          SELECT FROM charges c WHERE c.work_id=a.work_id AND c.process_run_id=$1)),
  'work_items',coalesce((SELECT jsonb_object_agg(entry,receipt) FROM totals WHERE kind='work'),'{}'::jsonb),
  'nodes',coalesce((SELECT jsonb_object_agg(node_key,coalesce(t.receipt,e.value) ||
      CASE WHEN k.duration IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('duration_seconds',k.duration) END)
      FROM by_key k LEFT JOIN totals t ON t.kind='activity' AND t.entry=k.node_key),'{}'::jsonb),
  'occurrences',coalesce((SELECT jsonb_object_agg(n.id,jsonb_build_object(
      'node_key',n.node_key,'direct',coalesce(own.receipt,e.value),'inclusive',coalesce(incl.receipt,e.value),
      'duration_seconds',CASE WHEN n.duration IS NOT NULL THEN greatest(0,n.duration) END))
      FROM nodes n LEFT JOIN totals own ON own.kind='own' AND own.entry=n.id::text
      LEFT JOIN totals incl ON incl.kind='all' AND incl.entry=n.id::text),'{}'::jsonb)),
  ARRAY(SELECT id FROM visible ORDER BY id)
FROM empty_summary e
WHERE EXISTS(SELECT FROM visible WHERE id=$1)
