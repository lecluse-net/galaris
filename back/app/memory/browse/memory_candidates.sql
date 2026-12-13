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
       jsonb_build_object(
           'id', m.id, 'revision', m.revision, 'lock_version', m.lock_version,
           'topic_id', m.topic_id, 'document_id', NULL, 'document_revision', NULL,
           'thumbnail_id', NULL, 'summary_outdated', false,
           'owner_agent_id', m.owner_agent_id, 'owner_user_id', m.owner_user_id,
           'title', m.title, 'provider_code', m.provider_code, 'node_kind', m.node_kind,
           'document_format', 'text', 'content_type', m.content_type, 'media_type', m.media_type,
           'content_profile', 'rich-text', 'content_profile_version', m.content_profile_version,
           'filename', m.metadata->>'memory_filename', 'keywords', m.keywords, 'metadata', m.metadata,
           'visibility', CASE WHEN ownership.public_projection THEN 'public' ELSE 'private' END,
           'read_only', m.read_only, 'deletion_protected', m.deletion_protected,
           'source_managed', m.source_managed, 'managed_source_kind', m.managed_source_kind,
           'managed_source_ref', m.managed_source_ref, 'content_hash', m.content_hash,
           'file_sha256', m.file_sha256, 'file_media_type', m.file_media_type,
           'file_size_bytes', m.file_size_bytes, 'primary_url', m.primary_url,
           'size_bytes', m.size_bytes, 'last_accessed_at', m.last_accessed_at, 'access_count', m.access_count,
           'valid_from', m.valid_from, 'valid_until', m.valid_until, 'temporal', m.temporal,
           'old_at', m.old_at, 'old_reason', m.old_reason, 'created_at', m.created_at, 'updated_at', m.updated_at,
           'access', jsonb_build_object(
               'can_read', true,
               'can_write', ownership.owned AND NOT m.read_only AND m.node_kind NOT IN ('attachment', 'folder')
           )
       ) AS item,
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
    SELECT m.metadata ?| ARRAY['evidence_validator', 'source_evidence']
        OR EXISTS (
            SELECT FROM public.memory_sources marked
            WHERE marked.item_id = m.id
              AND marked.metadata ?| ARRAY['evidence_validator', 'source_evidence']
        ) AS required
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
