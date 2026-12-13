SELECT m.id AS source_id, 'messenger_message' AS source_kind,
       NULL::uuid AS call_id, NULL::uuid AS work_id,
       left(concat(m.platform,' · ',m.room_id,' · ',coalesce(nullif(m.user_id,''),m.direction)),400) AS label,
       'Messenger' AS model, m.created_at, m.text AS input_preview
  FROM messenger_messages m JOIN connections c ON c.id=m.connection_id
 WHERE m.deleted_at IS NULL AND m.room_id IS NOT NULL AND trim(m.text)<>''
   AND ($1::int IS NULL OR EXISTS (
       SELECT FROM agents a WHERE a.id=c.agent_id AND a.user_id=$1 AND a.deleted_at IS NULL
   ))
   AND ($2='%%' OR m.text ILIKE $2 OR m.remote_message_id ILIKE $2 OR m.room_id ILIKE $2
        OR m.user_id ILIKE $2 OR m.platform ILIKE $2)
 ORDER BY m.created_at DESC,m.id DESC LIMIT $3
