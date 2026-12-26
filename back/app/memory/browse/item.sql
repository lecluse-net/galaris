-- Only project an admitted row, in the same snapshot as its access decision.
SELECT jsonb_build_object(
           'id', m.id, 'revision', m.revision, 'lock_version', m.lock_version,
           'topic_id', m.topic_id, 'document_id', NULL, 'document_revision', NULL,
           'thumbnail_id', NULL, 'summary_outdated', false,
           'owner_agent_id', m.owner_agent_id, 'owner_user_id', m.owner_user_id,
           'title', m.title, 'provider_code', m.provider_code, 'node_kind', m.node_kind,
           'document_format', 'text', 'content_type', m.content_type, 'media_type', m.media_type,
           'content_profile', 'rich-text', 'content_profile_version', m.content_profile_version,
           'filename', m.metadata->>'memory_filename', 'keywords', m.keywords, 'metadata', m.metadata,
           'visibility', s.visibility,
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
               'can_write', s.can_write
           )
       ) AS item
FROM public.memory_items m
WHERE s.node_kind <> 'document' AND m.id = s.id
UNION ALL
/* Document item */
OFFSET 0
