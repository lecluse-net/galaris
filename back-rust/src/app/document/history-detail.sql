SELECT a.allowed,
       CASE WHEN r.id IS NOT NULL THEN jsonb_build_object(
           'revision',r.revision,'media_type',r.media_type,'content_profile_version',r.content_profile_version,
           'document_format',a.document_format,'format_version',r.format_version,'task_id',r.work_id,
           'content_hash',r.content_hash,'author_agent_id',r.author_agent_id,'author_user_id',r.author_user_id,
           'created_at',r.created_at
       ) END AS metadata,
       r.provider_code,r.resource_id,r.content,r.file_id,r.content_type,r.media_type
FROM access a
LEFT JOIN public.document_revisions r ON r.document_id = a.id AND r.revision = $7 AND a.allowed
    AND (r.document_content_version IS TRUE OR (r.document_content_version IS NULL AND (
         r.revision = 1 OR (r.work_id IS NOT NULL AND r.content_hash <> (
             SELECT old.content_hash FROM public.document_revisions old
             WHERE old.document_id = r.document_id AND old.revision < r.revision
             ORDER BY old.revision DESC LIMIT 1
         ))
    )))
