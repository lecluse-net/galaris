SELECT d.id, 'data://' || d.id AS uri, d.title, d.topic_id, d.revision,
       d.lock_version, d.owner_agent_id, d.owner_user_id,
       a.global_access, a.group_access, d.keywords, d.metadata, d.read_only,
       octet_length(d.content)::bigint AS size,
       encode(sha256(convert_to(d.content, 'UTF8')), 'hex') AS checksum,
       d.summary_content, d.summary_pending, d.summary_media_type,
       a.can_write, a.can_manage, a.can_manage AS can_delete,
       d.created_at, d.updated_at, d.content, d.share_id, d.deletion_protected
FROM authorized_data a
JOIN public.documents d ON d.id = a.id
