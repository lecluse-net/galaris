-- Non-Document candidates for one authorized Agent. The caller must resolve
-- requires_source_check before returning any results or counts from that scope.
SELECT m.id,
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
        OR coalesce(m.managed_source_kind IN ('file_catalogue', 'media_analysis'), false)
        OR (m.metadata->>'evidence_validator' IS NOT NULL AND NOT sources.independent)) AS requires_source_check
FROM public.memory_items m
LEFT JOIN document_refs structure ON m.node_kind IN ('attachment', 'folder')
   AND structure.id = m.id AND structure.node_kind = m.node_kind
CROSS JOIN LATERAL (
    SELECT coalesce(m.owner_agent_id = $1, false) AS owned,
           m.source_managed AND m.owner_agent_id IS NULL AND m.owner_user_id IS NULL AS public_projection
) ownership
CROSS JOIN LATERAL (
    SELECT count(*) FILTER (WHERE s.metadata->>'evidence_validator' IS NULL) > 0 AS independent,
           count(*) FILTER (
               WHERE s.metadata->>'evidence_validator' = 'conversation'
                 AND CASE WHEN jsonb_typeof(s.metadata->'source_evidence') = 'array'
                          THEN jsonb_array_length(s.metadata->'source_evidence') > 0
                          ELSE false END
           ) > 0 AS needs_conversation_check
    FROM public.memory_sources s
    WHERE s.item_id = m.id AND m.metadata->>'evidence_validator' IS NOT NULL
) sources
WHERE m.deleted_at IS NULL AND m.node_kind <> 'document'
  AND CASE WHEN m.node_kind IN ('attachment', 'folder') THEN structure.id IS NOT NULL
           ELSE ownership.owned OR ownership.public_projection
      END
  -- Unknown-only evidence fails closed. Conversation presence just selects
  -- the appropriate future validator and never grants access by itself.
  AND (m.metadata->>'evidence_validator' IS NULL OR sources.independent OR sources.needs_conversation_check)
