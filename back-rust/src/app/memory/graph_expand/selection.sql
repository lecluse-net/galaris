expand_request AS (
    SELECT ($2::jsonb->>'item_id')::uuid AS focus,
           ($2::jsonb->>'children_only')::boolean AS children,
           ($2::jsonb->>'limit')::int AS page_size,
           ($2::jsonb#>>'{cursor,id}')::uuid AS after_edge,
           ($2::jsonb#>>'{cursor,activity_at}')::timestamptz AS after_activity,
           ($2::jsonb#>>'{cursor,role_rank}')::int AS after_rank,
           ARRAY(SELECT jsonb_array_elements_text($2::jsonb->'known_item_ids')::uuid) AS known
),
expand_focus AS (
    SELECT r.*,
           EXISTS (SELECT FROM eligible m WHERE m.id = r.focus) AS is_item,
           EXISTS (SELECT FROM public.memory_context_nodes n
                   WHERE n.id = r.focus AND n.owner_agent_id = $1) AS is_context
    FROM expand_request r
),
expand_adjacent AS (
    SELECT l.id, l.source_item_id, l.target_item_id, l.relation_type, l.confidence, l.suggested,
           CASE WHEN l.source_item_id = f.focus THEN l.target_item_id ELSE l.source_item_id END AS neighbor
    FROM expand_focus f
    JOIN public.memory_links l ON l.source_item_id = f.focus OR l.target_item_id = f.focus
    WHERE f.is_item AND l.deleted_at IS NULL AND (NOT f.children OR
        (l.source_item_id = f.focus AND l.relation_type = 'parent_of' AND NOT l.suggested))
    UNION ALL
    SELECT e.id, e.context_node_id, e.item_id, e.relation_type, 1::float8, false, e.item_id
    FROM expand_focus f
    JOIN public.memory_context_edges e ON e.context_node_id = f.focus
    WHERE NOT f.is_item AND f.is_context AND NOT f.children
),
-- The cursor belongs to the last edge, even if several edges point to one item.
expand_window AS (
    SELECT a.*, m.activity_at, CASE WHEN f.children THEN m.role_rank END AS rank_key
    FROM expand_adjacent a
    JOIN eligible m ON m.id = a.neighbor
    CROSS JOIN expand_focus f
    WHERE a.neighbor <> ALL(f.known)
      AND (f.after_edge IS NULL
           OR (f.children AND m.role_rank > f.after_rank)
           OR ((NOT f.children OR m.role_rank = f.after_rank)
               AND (m.activity_at < f.after_activity
                    OR (m.activity_at = f.after_activity AND a.id > f.after_edge))))
    ORDER BY rank_key, m.activity_at DESC, a.id
    LIMIT (SELECT page_size + 1 FROM expand_focus)
),
expand_page AS (
    SELECT w.*, row_number() OVER (ORDER BY rank_key, activity_at DESC, id) AS ord
    FROM expand_window w
    ORDER BY ord
    LIMIT (SELECT page_size FROM expand_focus)
),
page_edges AS (
    SELECT id, source_item_id, target_item_id, relation_type, confidence, suggested, ord FROM expand_page
),
selected AS (
    SELECT focus AS id, 0::bigint AS ord FROM expand_focus WHERE is_item AND children
    UNION ALL
    SELECT neighbor, min(ord) FROM expand_page GROUP BY neighbor
),
-- On a memory focus, conversations are additional edges outside the link page.
contexts AS (
    SELECT e.context_node_id, e.item_id, e.id, e.relation_type, row_number() OVER (ORDER BY e.id) AS ord
    FROM expand_focus f
    JOIN public.memory_context_edges e ON e.item_id = f.focus
    JOIN public.memory_context_nodes n ON n.id = e.context_node_id AND n.owner_agent_id = $1
    WHERE f.is_item AND NOT f.children AND n.id <> ALL(f.known)
),
page_info AS (
    SELECT CASE WHEN more THEN (
               SELECT jsonb_build_object('id', id, 'activity_at', activity_at, 'role_rank', rank_key)
               FROM expand_page ORDER BY ord DESC LIMIT 1
           ) END AS next_cursor,
           more AS has_more, false AS edges_truncated, is_item OR is_context AS found, children
    FROM expand_focus f
    CROSS JOIN LATERAL (SELECT (SELECT count(*) FROM expand_window) > f.page_size AS more) p
)
