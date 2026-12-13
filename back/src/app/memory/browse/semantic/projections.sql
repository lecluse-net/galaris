/* browse selection */,
-- Recheck the live library scope before limiting by distance. A stale
-- Document companion must not supply passages for a new canonical revision.
projections AS MATERIALIZED (
    SELECT p.id, p.item->>'title' AS title, (p.item->>'revision')::integer AS revision,
           (p.item->>'lock_version')::integer AS lock_version,
           p.item->>'content_hash' AS content_hash, m.semantic_fingerprint AS fingerprint,
           manifest.dimensions, manifest.chunk_count, m.node_kind='document' AS document,
           m.managed_source_kind IS NOT DISTINCT FROM 'messenger_contact' AS contact,
           m.managed_source_kind IS NOT DISTINCT FROM 'topic' AS topic
    FROM potential p
    JOIN public.memory_items m ON m.id = p.id AND m.deleted_at IS NULL
    JOIN public.memory_embedding_manifests manifest ON manifest.item_id = p.id
        AND manifest.model_key = $3 AND manifest.source_fingerprint = m.semantic_fingerprint
        AND manifest.index_version = $4
    CROSS JOIN LATERAL (/* media analysis admission */) media
    WHERE media.decision = 1
      AND m.semantic_fingerprint <> ''
      AND (p.item->>'node_kind' <> 'document' OR (
          m.node_kind = 'document' AND m.metadata->>'document_content_hash' = p.item->>'content_hash'
          AND m.owner_agent_id IS NOT DISTINCT FROM (p.item->>'owner_agent_id')::integer
          AND m.owner_user_id IS NOT DISTINCT FROM (p.item->>'owner_user_id')::integer
          AND m.metadata->>'document_source_revision' = p.item->>'document_revision'
          AND m.metadata->>'document_summary_hash' = p.item->'metadata'->>'document_summary_hash'
          AND m.title = p.item->>'title' AND m.keywords = p.item->'keywords'
      ))
      /* complete manifest */
)
