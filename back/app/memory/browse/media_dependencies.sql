-- Visit each source edge once. Multiple paths to the same analysis must not
-- multiply its dependencies. Reachability uses UNION so it terminates on cycles.
WITH RECURSIVE edges(parent, key, value) AS (
    SELECT p.id, source.key, source.value FROM jsonb_each(CASE
        WHEN p.item->>'managed_source_kind' = 'media_analysis'
         AND (p.item->>'owner_agent_id')::integer = $1
         AND jsonb_typeof(p.item->'metadata'->'runtime') = 'string'
         AND jsonb_typeof(p.item->'metadata'->'sources') = 'object'
        THEN p.item->'metadata'->'sources' ELSE '{}'::jsonb END) source
    UNION
    SELECT child.id, source.key, source.value FROM edges edge
    JOIN public.memory_items child ON child.id = CASE
       WHEN edge.key COLLATE "C" ~ '^memory://[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$'
         THEN substring(edge.key FROM 10)::uuid END
       AND child.owner_agent_id=$1 AND child.managed_source_kind='media_analysis'
       AND child.deleted_at IS NULL AND child.content_hash=edge.value #>> '{}'
    CROSS JOIN LATERAL jsonb_each(CASE
       WHEN jsonb_typeof(child.metadata->'runtime')='string'
        AND jsonb_typeof(child.metadata->'sources')='object' AND child.metadata->'sources'<>'{}'::jsonb
       THEN child.metadata->'sources' ELSE '{"":null}'::jsonb END) source
), references_to(parent, child) AS MATERIALIZED (
    SELECT parent, substring(key FROM 10)::uuid FROM edges
    WHERE key COLLATE "C" ~ '^memory://[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$'
), reach(parent, child) AS (
    SELECT parent, child FROM references_to
    UNION
    SELECT r.parent, e.child FROM reach r JOIN references_to e ON e.parent=r.child
), flattened AS (
    -- An ambiguous digest, malformed dependency or cycle cannot prove access.
    SELECT key, CASE WHEN count(DISTINCT value)=1 THEN (array_agg(value))[1] END AS value
    FROM edges GROUP BY key
    UNION ALL SELECT '', NULL::jsonb WHERE EXISTS (SELECT FROM reach WHERE parent=child)
)
