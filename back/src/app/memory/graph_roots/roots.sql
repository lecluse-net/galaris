options AS (
    SELECT * FROM jsonb_to_record($2) AS request(
        "limit" int, edge_limit int, order_by text, defer_resource_children bool,
        defer_resource_files bool, cursor jsonb, include_matching_roots bool, known_item_ids uuid[])
), candidates AS MATERIALIZED (
    SELECT m.id, m.activity_at, CASE WHEN o.order_by='hierarchy' THEN m.role_rank END AS rank
    FROM eligible m CROSS JOIN options o
    WHERE NOT ((o.defer_resource_children OR (o.defer_resource_files AND m.node_kind <> 'directory'))
        AND EXISTS (
            SELECT FROM public.memory_links l JOIN eligible p ON p.id=l.source_item_id
            WHERE l.target_item_id=m.id AND l.relation_type='parent_of' AND NOT l.suggested
              AND l.deleted_at IS NULL AND p.node_kind='directory'
              AND length(p.primary_url)<length(m.primary_url)
              AND starts_with(m.primary_url, rtrim(p.primary_url,'/') || '/')
        ))
), batch AS (
    SELECT c.*, row_number() OVER (ORDER BY rank,activity_at DESC,id) AS ord
    FROM candidates c CROSS JOIN options o
    WHERE o.cursor IS NULL OR coalesce(rank,0)>coalesce((o.cursor->>'role_rank')::int,0)
       OR ((rank IS NULL OR rank=(o.cursor->>'role_rank')::int)
           AND (activity_at<(o.cursor->>'activity_at')::timestamptz
               OR (activity_at=(o.cursor->>'activity_at')::timestamptz AND id>(o.cursor->>'id')::uuid)))
    ORDER BY rank,activity_at DESC,id LIMIT (SELECT "limit"+1 FROM options)
), selected AS (
    SELECT id,ord FROM batch WHERE ord <= (SELECT "limit" FROM options)
), visible AS (
    SELECT id FROM candidates WHERE (SELECT include_matching_roots FROM options)
    UNION ALL SELECT id FROM selected
    UNION ALL SELECT e.id FROM eligible e CROSS JOIN options o
    WHERE NOT o.include_matching_roots AND e.id=ANY(o.known_item_ids)
), links AS (
    SELECT l.id,l.source_item_id,l.target_item_id,l.relation_type,l.confidence,l.suggested,
           row_number() OVER (ORDER BY l.created_at DESC,l.id) AS ord
    FROM public.memory_links l
    WHERE l.deleted_at IS NULL AND (
        (l.source_item_id IN (SELECT id FROM selected) AND l.target_item_id IN (SELECT id FROM visible))
        OR (l.target_item_id IN (SELECT id FROM selected) AND l.source_item_id IN (SELECT id FROM visible)))
    ORDER BY l.created_at DESC,l.id LIMIT (SELECT edge_limit+1 FROM options)
), page_edges AS (
    SELECT * FROM links WHERE ord <= (SELECT edge_limit FROM options)
), conversations AS (
    SELECT e.context_node_id,e.item_id,e.id,e.relation_type,
           row_number() OVER (ORDER BY n.activity_at DESC,e.id) AS ord
    FROM public.memory_context_edges e JOIN public.memory_context_nodes n ON n.id=e.context_node_id
    WHERE n.owner_agent_id=$1 AND e.item_id IN (SELECT id FROM selected)
    ORDER BY n.activity_at DESC,e.id LIMIT (SELECT edge_limit+1 FROM options)
), contexts AS (
    SELECT * FROM conversations WHERE ord <= (SELECT edge_limit FROM options)
), page_info AS (
    SELECT CASE WHEN more THEN (
        SELECT jsonb_build_object('id',id,'activity_at',activity_at,'role_rank',rank)
        FROM batch WHERE ord=o."limit"
    ) END AS next_cursor, more AS has_more,
    EXISTS (SELECT FROM links WHERE ord>o.edge_limit)
        OR EXISTS (SELECT FROM conversations WHERE ord>o.edge_limit) AS edges_truncated,
    true AS found, o.defer_resource_children OR o.defer_resource_files AS children
    FROM options o CROSS JOIN LATERAL (SELECT EXISTS(SELECT FROM batch WHERE ord>o."limit") AS more) b
)
