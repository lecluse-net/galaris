SELECT jsonb_build_object(
    'id',m.id,'owner_agent_id',m.owner_agent_id,'owner_user_id',m.owner_user_id,
    'topic_id',m.topic_id,'document_id',NULL,'document_revision',NULL,
    'thumbnail_id',NULL,'summary_outdated',false,
    'title',m.title,'revision',m.revision,'lock_version',m.lock_version,
    'node_kind',m.node_kind,'document_format','text','provider_code',m.provider_code,
    'content_profile','rich-text','content_profile_version',m.content_profile_version,
    'content_type',m.content_type,'media_type',m.media_type,'filename',m.metadata->>'memory_filename',
    'visibility','private','read_only',m.read_only,'deletion_protected',m.deletion_protected,
    'source_managed',m.source_managed,'managed_source_kind',m.managed_source_kind,
    'managed_source_ref',m.managed_source_ref,'content_hash',m.content_hash,'size_bytes',m.size_bytes,
    'keywords',m.keywords,'metadata',m.metadata,'temporal',m.temporal,'valid_from',m.valid_from,
    'valid_until',m.valid_until,'last_accessed_at',m.last_accessed_at,'access_count',m.access_count,
    'created_at',m.created_at,'updated_at',m.updated_at,'old_at',m.old_at,'old_reason',m.old_reason,
    'file_sha256',m.file_sha256,'file_media_type',m.file_media_type,'file_size_bytes',m.file_size_bytes,
    'primary_url',m.primary_url,'urls',ARRAY(
        SELECT u.url FROM public.memory_urls u WHERE u.memory_node_id=m.id
        ORDER BY (u.url=m.primary_url) DESC NULLS LAST,u.url
    ),'access',jsonb_build_object('can_read',true,'can_write',$2::boolean)
)
FROM public.memory_items m WHERE m.id=$1
