-- Take the journal window before filtering pending output and joining files.
-- Preserve the first appearance of each file in chronological message order.
WITH recent AS (
    SELECT id, created_at, messenger_room_id, platform, service_id, metadata
    FROM public.messenger_messages
    WHERE connection_id=$1 AND room_id=$2 AND deleted_at IS NULL
    ORDER BY created_at DESC, id DESC
    LIMIT $5
), attachments AS (
    SELECT DISTINCT ON (f.id) f.id, stored.name,
           coalesce(nullif(f.mime_type,''),'application/octet-stream') AS media_type,
           f.size_bytes AS size, m.created_at, m.id AS message, link.position
    FROM recent m
    JOIN public.messenger_message_files link ON link.message_id=m.id
    JOIN public.messenger_files f ON f.id=link.file_id AND f.connection_id=$1 AND f.deleted_at IS NULL
    JOIN public.file_agent_access rights ON rights.file_id=f.id AND rights.agent_id=$7 AND rights.in_chat
    JOIN public.files stored ON stored.id=f.id AND stored.backend='disk'
        AND stored.deleted_at IS NULL AND stored.purged_at IS NULL
    WHERE m.messenger_room_id=$3 AND m.platform='internal' AND (m.service_id=$4 OR m.service_id IS NULL)
      AND m.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
    ORDER BY f.id,m.created_at,m.id,link.position
)
SELECT id,name,media_type,size FROM attachments
ORDER BY created_at,message,position LIMIT $6
