SELECT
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
        'access', jsonb_build_object('can_read', true, 'can_write', s.can_write)
    ) AS item
FROM public.documents d
LEFT JOIN public.memory_items legacy ON legacy.id = s.companion_id
WHERE s.node_kind = 'document' AND d.id = s.id
