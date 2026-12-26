-- Non-Document candidates for one authorized Agent. The caller must resolve
-- requires_source_check before returning any results or counts from that scope.
SELECT m.id,
       CASE WHEN search.literal IS NOT NULL THEN
           m.search_vector_folded @@ search.memory_query
           OR strpos(lower(m.title), lower(search.literal)) > 0
           OR strpos(lower(m.search_text), lower(search.literal)) > 0
       END AS lexical_match,
       CASE WHEN search.literal IS NOT NULL THEN
           CASE WHEN search.entity_prefix IS NOT NULL AND lower(m.title) = lower(search.literal) THEN 2
                ELSE ts_rank_cd(m.search_vector_folded, search.memory_query) END
           + CASE WHEN m.search_vector_folded @@ search.entity_query THEN 1 ELSE 0 END
       END AS lexical_rank,
       m.node_kind, m.owner_agent_id, m.source_managed, m.managed_source_kind,
       m.valid_from, m.valid_until, m.temporal AS anchor, m.keywords,
       m.metadata->>'memory_role' AS memory_role, NULL::uuid AS canonical_topic,
       m.revision, m.lock_version, m.content_hash, m.title,
       CASE WHEN ownership.public_projection THEN 'public' ELSE 'private' END AS visibility,
       m.access_count, m.last_accessed_at, m.created_at, m.updated_at,
       ownership.owned AND NOT m.read_only AND m.node_kind NOT IN ('attachment', 'folder') AS can_write,
       NULL::uuid AS companion_id,
       (coalesce(structure.requires_source_check, false)
        OR (evidence.required
            AND NOT sources.admitted AND sources.needs_provider)) AS requires_source_check
FROM public.memory_items m
CROSS JOIN criteria search
LEFT JOIN document_refs structure ON m.node_kind IN ('attachment', 'folder')
   AND structure.id = m.id AND structure.node_kind = m.node_kind
CROSS JOIN LATERAL (
    SELECT coalesce(m.owner_agent_id = $1, false) AS owned,
           m.source_managed AND m.owner_agent_id IS NULL AND m.owner_user_id IS NULL AS public_projection
) ownership
CROSS JOIN LATERAL (
    SELECT (/* requires evidence */) AS required
    -- Share the evidence lookup between admission and the provider check.
    OFFSET 0
) evidence
CROSS JOIN LATERAL (
    SELECT count(*) FILTER (WHERE proof.decision = 1) > 0 AS admitted,
           count(*) FILTER (WHERE proof.decision = 2) > 0 AS needs_provider
    FROM public.memory_sources source
    CROSS JOIN LATERAL (/* source admission */) proof
    WHERE source.item_id = m.id AND evidence.required
) sources
WHERE m.deleted_at IS NULL AND m.node_kind <> 'document'
  AND CASE WHEN m.node_kind IN ('attachment', 'folder') THEN structure.id IS NOT NULL
           ELSE ownership.owned OR ownership.public_projection
      END
  AND (NOT evidence.required OR sources.admitted OR sources.needs_provider)
