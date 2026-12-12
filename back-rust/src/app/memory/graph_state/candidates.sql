WITH refs AS MATERIALIZED (/* document rights */),
requested AS (
    SELECT id AS node, id AS item FROM unnest($2::uuid[]) id
    UNION
    SELECT n.id, e.item_id
    FROM public.memory_context_nodes n
    JOIN public.memory_context_edges e ON e.context_node_id = n.id
    WHERE n.id = ANY($2) AND n.owner_agent_id = $1
)
SELECT r.node, m.id, m.lock_version
FROM requested r
JOIN public.memory_items m ON m.id = r.item AND m.deleted_at IS NULL
/* graph filters */
