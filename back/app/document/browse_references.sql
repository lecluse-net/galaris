SELECT
    d.id,
    CASE WHEN search.literal IS NOT NULL THEN
        lexical.vector @@ search.memory_query
        OR strpos(lower(d.title), lower(search.literal)) > 0
        OR strpos(lower(d.search_text), lower(search.literal)) > 0
    END AS lexical_match,
    CASE WHEN search.literal IS NOT NULL THEN
        CASE WHEN search.entity_prefix IS NOT NULL AND lower(d.title) = lower(search.literal) THEN 2
             ELSE ts_rank_cd(lexical.vector, search.memory_query) END
        + CASE WHEN lexical.vector @@ search.entity_query THEN 1 ELSE 0 END
    END AS lexical_rank,
    jsonb_build_object(
        'id', d.id, 'document_id', d.id, 'topic_id', d.topic_id, 'thumbnail_id', d.thumbnail_id,
        'revision', d.revision, 'document_revision', d.revision, 'lock_version', d.lock_version,
        'summary_outdated', d.summary_pending AND d.summary_size_bytes > 0,
        'owner_agent_id', d.owner_agent_id, 'owner_user_id', d.owner_user_id,
        'title', d.title, 'provider_code', d.provider_code,
        'node_kind', 'document', 'document_format', d.document_format,
        'content_type', d.content_type, 'media_type', d.media_type,
        'content_profile', CASE WHEN d.deletion_protected THEN 'rich-text' ELSE 'document' END,
        'content_profile_version', d.content_profile_version, 'filename', d.filename,
        'keywords', d.keywords, 'visibility', d.visibility, 'read_only', d.read_only,
        'metadata', coalesce(legacy.metadata, '{}'::jsonb) || jsonb_build_object(
            'document_source_revision', d.revision, 'document_summary_hash', d.summary_content_hash
        )
    ) || jsonb_build_object(
        'source_managed', false, 'managed_source_kind', NULL, 'managed_source_ref', NULL,
        'deletion_protected', d.deletion_protected,
        'content_hash', d.content_hash, 'size_bytes', d.size_bytes,
        'file_sha256', NULL, 'file_media_type', NULL, 'file_size_bytes', NULL,
        'primary_url', legacy.primary_url,
        'last_accessed_at', d.last_accessed_at, 'access_count', d.access_count,
        'valid_from', d.valid_from, 'valid_until', d.valid_until, 'temporal', d.temporal,
        'old_at', legacy.old_at, 'old_reason', legacy.old_reason,
        'created_at', d.created_at, 'updated_at', d.updated_at,
        'access', jsonb_build_object('can_read', true, 'can_write', acl.can_write)
    ) AS item,
    acl.requires_source_check
FROM document_refs acl
JOIN public.documents d ON d.id = acl.id AND acl.node_kind = 'document'
CROSS JOIN criteria search
-- Build the weighted vector once per authorized Document and only on the
-- lexical pass. The final ranked page and vector lookup already have IDs.
CROSS JOIN LATERAL (
    SELECT CASE WHEN search.literal IS NOT NULL AND search.exact_id IS NULL
                     AND search.ranked IS NULL THEN /* folded vector */ END AS vector
    FROM (SELECT d.title, d.keywords, d.search_text) fields
    OFFSET 0
) lexical
LEFT JOIN public.memory_items companion ON companion.id = d.id
LEFT JOIN LATERAL (
    -- A retained graph node may have been classified or owned by another
    -- Agent before this revision. It cannot provide canonical metadata.
    SELECT companion.metadata, companion.primary_url, companion.old_at, companion.old_reason
    WHERE companion.node_kind = 'document' AND companion.deleted_at IS NULL
      AND companion.owner_agent_id IS NOT DISTINCT FROM d.owner_agent_id
      AND companion.owner_user_id IS NOT DISTINCT FROM d.owner_user_id
      AND companion.metadata->>'document_source_revision' = d.revision::text
      AND companion.metadata->>'document_summary_hash' = d.summary_content_hash
      AND companion.title = d.title AND companion.keywords = d.keywords
) legacy ON true
WHERE d.deleted_at IS NULL AND d.document_format NOT IN ('data', 'dataset', 'process')
  AND (companion.id IS NULL OR companion.node_kind = 'document')
