-- Expand media analyses referenced through memory:// under the original
-- Agent. The dependency checker still admits each edge against memory_nodes,
-- including the source's native body hash and any evidence constraints.
WITH RECURSIVE edges(key, value, path) AS (
    SELECT source.key, source.value, ARRAY[p.id]
    FROM jsonb_each(CASE
        WHEN p.item->>'managed_source_kind' = 'media_analysis'
         AND (p.item->>'owner_agent_id')::integer = $1
         AND jsonb_typeof(p.item->'metadata'->'runtime') = 'string'
         AND jsonb_typeof(p.item->'metadata'->'sources') = 'object'
        THEN p.item->'metadata'->'sources' ELSE '{}'::jsonb END) source
    UNION ALL
    SELECT source.key, source.value, array_append(edge.path, child.id)
    FROM edges edge
    JOIN public.memory_items child ON child.id = CASE
        WHEN edge.key COLLATE "C" ~ '^memory://[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$'
        THEN substring(edge.key FROM 10)::uuid END
        AND child.owner_agent_id=$1 AND child.managed_source_kind='media_analysis'
        AND child.deleted_at IS NULL AND child.content_hash=edge.value #>> '{}'
    -- A cycle or malformed dependency set contributes a denied sentinel
    -- instead of disappearing from the universal source check.
    CROSS JOIN LATERAL jsonb_each(CASE
        WHEN NOT child.id=ANY(edge.path) AND jsonb_typeof(child.metadata->'runtime')='string'
          AND jsonb_typeof(child.metadata->'sources')='object' AND child.metadata->'sources'<>'{}'::jsonb
        THEN child.metadata->'sources' ELSE '{"":null}'::jsonb END) source
), bounded AS MATERIALIZED (
    SELECT key,value FROM edges LIMIT 1025
), flattened AS (
    -- The same URI may occur through several paths. Conflicting checksums
    -- invalidate the whole result, even if one of them matches today.
    SELECT key, CASE WHEN count(DISTINCT value)=1 THEN (array_agg(value))[1] END AS value
    FROM bounded GROUP BY key
)
