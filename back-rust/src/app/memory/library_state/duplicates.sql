WITH passages AS (
    SELECT m.id, m.owner_agent_id, m.temporal, c.dimensions, c.embedding
    FROM public.memory_items m
    JOIN public.memory_embedding_chunks c
      ON c.item_id = m.id AND c.source_fingerprint = m.semantic_fingerprint
    WHERE c.model_key = $2 AND m.deleted_at IS NULL
      AND m.node_kind = 'memory' AND NOT m.source_managed
      AND ($1::integer IS NULL OR m.owner_agent_id = $1)
      AND (m.valid_from IS NULL OR m.valid_from <= now())
      AND (m.valid_until IS NULL OR m.valid_until > now())
), candidates AS (
    SELECT a.owner_agent_id, a.id AS first_memory_id, b.id AS second_memory_id,
           max(1.0 - (a.embedding OPERATOR(public.<=>) b.embedding)) AS similarity
    FROM passages a JOIN passages b
      ON a.id < b.id AND a.owner_agent_id = b.owner_agent_id AND a.dimensions = b.dimensions
     AND a.temporal IS NOT DISTINCT FROM b.temporal
    GROUP BY a.owner_agent_id, a.id, b.id
    UNION ALL
    SELECT a.owner_agent_id, a.id, b.id, 1.0::float8
    FROM public.memory_items a JOIN public.memory_items b
      ON a.id < b.id AND a.owner_agent_id = b.owner_agent_id AND a.file_sha256 = b.file_sha256
    WHERE a.deleted_at IS NULL AND b.deleted_at IS NULL AND a.file_sha256 IS NOT NULL
      AND a.node_kind IN ('file', 'attachment') AND b.node_kind IN ('file', 'attachment')
      AND ($1::integer IS NULL OR a.owner_agent_id = $1)
), matching AS MATERIALIZED (
    SELECT * FROM candidates WHERE similarity >= $3
), page AS (
    SELECT * FROM matching ORDER BY similarity DESC, first_memory_id, second_memory_id LIMIT $4
)
SELECT (SELECT count(*) FROM matching),
       coalesce(jsonb_agg(jsonb_build_object(
           'owner_agent_id', p.owner_agent_id, 'similarity', least(1.0, p.similarity),
           'first_memory_id', a.id, 'first_title', a.title,
           'second_memory_id', b.id, 'second_title', b.title
       ) ORDER BY p.similarity DESC, a.id, b.id), '[]'::jsonb)
FROM page p
JOIN public.memory_items a ON a.id = p.first_memory_id
JOIN public.memory_items b ON b.id = p.second_memory_id
-- As in the original API, discard non-finite cosine scores after pagination.
WHERE p.similarity < 'Infinity'::float8
