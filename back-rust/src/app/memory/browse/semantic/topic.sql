/* browse selection */,
-- Inferred Topics must point to a readable, live candidate in the current
-- Agent and Contact scope. A public title alone cannot influence the order.
anchors AS (
    SELECT m.id, m.semantic_fingerprint, manifest.chunk_count
    FROM public.memory_items m
    JOIN public.memory_embedding_manifests manifest ON manifest.item_id=m.id
        AND manifest.model_key=$3 AND manifest.source_fingerprint=m.semantic_fingerprint
        AND manifest.index_version=$4 AND manifest.dimensions=public.vector_dims($8::text::public.vector)
    WHERE m.managed_source_kind='topic' AND m.metadata->>'memory_role'='topic'
      AND m.semantic_fingerprint <> '' AND (/* canonical projection */)
      /* complete manifest */
      AND EXISTS (
          SELECT FROM public.memory_links link JOIN potential p ON p.id=link.target_item_id
          WHERE link.source_item_id=m.id AND link.relation_type='topic_contains'
            AND NOT link.suggested AND link.deleted_at IS NULL
            AND p.item->>'managed_source_kind' IS DISTINCT FROM 'media_analysis'
            AND (p.item->>'node_kind'<>'document'
                 OR link.projection_key IS DISTINCT FROM 'memory.topic_membership')
      )
)
SELECT a.id, 1::float8 - (c.embedding OPERATOR(public.<=>) $8::text::public.vector) AS affinity
FROM anchors a JOIN public.memory_embedding_chunks c
 ON c.item_id=a.id AND c.model_key=$3 AND c.source_fingerprint=a.semantic_fingerprint
 AND c.chunk_index BETWEEN 0 AND a.chunk_count-1
ORDER BY affinity DESC, a.id LIMIT 1
