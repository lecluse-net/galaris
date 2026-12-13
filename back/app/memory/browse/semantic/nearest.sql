, nearest AS (
    SELECT p.*, c.chunk_index, c.text, c.locator, c.embedding, c.distance
    FROM projections p
    CROSS JOIN LATERAL (
        SELECT c.chunk_index, c.text, c.locator, c.embedding,
               c.embedding OPERATOR(public.<=>) $9::text::public.vector AS distance
        FROM public.memory_embedding_chunks c
        WHERE c.item_id = p.id AND c.model_key = $3 AND c.source_fingerprint = p.fingerprint
          AND c.chunk_index BETWEEN 0 AND p.chunk_count - 1
          AND p.dimensions = public.vector_dims($9::text::public.vector)
        ORDER BY distance, c.chunk_index LIMIT 3
    ) c
    WHERE c.distance < 'Infinity'::double precision
    ORDER BY c.distance, p.id, c.chunk_index LIMIT 1500
)
SELECT id, title, revision, lock_version, fingerprint, content_hash, min(distance) AS distance,
       -- Coverage concerns all eligible records, including lexical-only
       -- records without a manifest. Never infer it from the nearest page.
       EXISTS (
           SELECT FROM potential p
           JOIN public.memory_items m ON m.id=p.id AND m.deleted_at IS NULL
           CROSS JOIN LATERAL (/* media analysis admission */) media
           WHERE media.decision=1
             AND (m.node_kind NOT IN ('attachment','folder') OR m.search_text <> '')
             AND NOT EXISTS (SELECT FROM projections indexed WHERE indexed.id=p.id)
       ) AS partial_index,
       (array_agg(embedding ORDER BY distance, chunk_index))[1]::text::jsonb AS embedding,
       jsonb_agg(jsonb_build_object('chunk_index', chunk_index, 'text', text, 'locator', locator)
                 ORDER BY distance, chunk_index) AS passages
FROM nearest
GROUP BY id, title, revision, lock_version, fingerprint, content_hash
ORDER BY distance, id LIMIT coalesce(($2::jsonb->>'candidate_limit')::integer,500)
