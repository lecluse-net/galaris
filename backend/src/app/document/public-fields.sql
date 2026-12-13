jsonb_build_object(
           'id',d.id,'topic_id',d.topic_id,'document_id',d.id,'thumbnail_id',d.thumbnail_id,
           'document_revision',d.revision,'summary_outdated',(d.summary_pending AND d.summary_size_bytes > 0),
           'revision',d.revision,'lock_version',d.lock_version,'owner_agent_id',d.owner_agent_id,
           'owner_user_id',d.owner_user_id,'provider_code',d.provider_code,'title',d.title,
           'node_kind','document','document_format',d.document_format,'format_version',d.format_version,
           'content_type',d.content_type,'media_type',d.media_type,
           'content_profile',CASE WHEN d.deletion_protected THEN 'rich-text' ELSE 'document' END,
           'content_profile_version',d.content_profile_version,'filename',d.filename,'keywords',d.keywords,
           'metadata',d.metadata,'visibility',d.visibility,'global_access',a.global_access,'read_only',d.read_only
       ) || jsonb_build_object(
           'deletion_protected',d.deletion_protected,'source_managed',false,'managed_source_kind',NULL,
           'managed_source_ref',NULL,'content_hash',d.content_hash,'file_sha256',NULL,'file_media_type',NULL,
           'file_size_bytes',NULL,'primary_url',CASE WHEN d.document_format='data' THEN 'data://' ELSE 'document://' END || d.id,
           'urls',ARRAY(SELECT u.url FROM public.document_urls u WHERE u.document_id=d.id ORDER BY u.url COLLATE "C"),
           'size_bytes',d.size_bytes,'last_accessed_at',d.last_accessed_at,'access_count',d.access_count,
           'valid_from',d.valid_from,'valid_until',d.valid_until,'temporal',d.temporal,'old_at',NULL,'old_reason',NULL,
           'created_at',d.created_at,'updated_at',d.updated_at,
           'access',jsonb_build_object('can_read',a.allowed,'can_write',a.can_write),
           'grants',ARRAY(SELECT jsonb_build_object('agent_id',g.agent_id,'can_write',g.can_write)
                          FROM public.share_grants g WHERE g.share_id=d.share_id AND g.agent_id IS NOT NULL ORDER BY g.agent_id)
       )
