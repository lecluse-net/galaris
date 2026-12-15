WITH selected AS (
    SELECT r.id,r.room_id,r.voice_session_id,r.sequence
    FROM conversation_rounds r WHERE id=$1
), linked AS (
    SELECT m.id, m.created_at, link.role,link.sequence,link.response_sequence
    FROM selected r JOIN conversation_round_messages link ON link.round_id=r.id
    JOIN messenger_messages m ON m.id=link.message_id AND m.deleted_at IS NULL
      AND m.messenger_room_id=r.room_id
    FOR SHARE OF link,m
), current_messages AS (
    SELECT id,created_at,role,
           row_number() OVER (ORDER BY response_sequence NULLS FIRST,sequence,id) AS position
    FROM linked
), anchor AS (
    SELECT id,created_at FROM current_messages WHERE role='input' ORDER BY position LIMIT 1
), prior_text AS (
    SELECT m.id,m.direction='outbound' AS ai,m.created_at
    FROM selected r JOIN messenger_messages m ON m.messenger_room_id=r.room_id CROSS JOIN anchor
    WHERE (r.voice_session_id IS NULL OR r.sequence IS NULL) AND m.deleted_at IS NULL
      AND (m.created_at,m.id)<(anchor.created_at,anchor.id)
      AND (length(trim(m.text))>0 OR m.metadata->'conversation_audio_transcripts' IS NOT NULL)
    ORDER BY m.created_at DESC,m.id DESC LIMIT 5
), prior_voice AS (
    SELECT p.id,r.room_id FROM selected r JOIN conversation_rounds p
      ON p.voice_session_id=r.voice_session_id AND p.sequence<r.sequence AND p.status='COMPLETED'
    ORDER BY p.sequence DESC LIMIT 3 FOR SHARE OF p
), wanted AS (
    SELECT id,true AS current_message,role='output' AS ai,position FROM current_messages
    UNION ALL SELECT id,false,ai,0 FROM prior_text
    UNION ALL SELECT m.id,false,link.role='output',0
      FROM prior_voice p JOIN conversation_round_messages link ON link.round_id=p.id
      JOIN messenger_messages m ON m.id=link.message_id AND m.deleted_at IS NULL AND m.messenger_room_id=p.room_id
)
SELECT w.current_message,w.ai,m.id,m.created_at,m.text,
       jsonb_build_object('display',u.display_name,'external',u.external_id,'user',m.user_id,
           'sender_display_name',m.metadata->>'sender_display_name','sender_id',m.metadata->>'sender_id',
           'room',m.room_id,'service',s.code,'transcripts',m.metadata->'conversation_audio_transcripts') AS context,
       coalesce((SELECT jsonb_agg(jsonb_build_object('name',f.name,'id',f.id,'kind',f.kind) ORDER BY a.position)
             FROM messenger_message_files a JOIN messenger_files f ON f.id=a.file_id AND f.deleted_at IS NULL
             WHERE a.message_id=m.id AND f.connection_id=m.connection_id
               AND (m.platform<>'internal' OR EXISTS (
                   SELECT FROM file_agent_access rights JOIN connections c ON c.agent_id=rights.agent_id
                   WHERE rights.file_id=f.id AND rights.in_chat AND c.id=m.connection_id))),'[]') AS files
FROM wanted w JOIN messenger_messages m ON m.id=w.id
LEFT JOIN messenger_users u ON u.id=m.messenger_user_id AND u.deleted_at IS NULL
LEFT JOIN services s ON s.id=m.service_id
ORDER BY w.current_message,w.position,m.created_at,m.id FOR SHARE OF m
