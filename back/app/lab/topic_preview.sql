WITH selected AS (
    SELECT m.id, m.room_id, m.remote_message_id, m.messenger_user_id, m.messenger_room_id,
           m.direction='outbound' AS outbound, m.text, m.created_at, count(*) OVER () AS total
      FROM messenger_messages m
     WHERE m.connection_id=$1 AND m.deleted_at IS NULL
       AND m.room_id IN (
           SELECT room_id FROM messenger_messages
            WHERE connection_id=$1 AND direction='inbound' AND user_id=$2 AND deleted_at IS NULL
       )
       AND (m.direction='outbound' OR m.user_id=$2)
       AND m.created_at BETWEEN $3 AND $4 AND trim(m.text)<>''
     ORDER BY m.created_at,m.id
), detected AS (
    SELECT DISTINCT ON (s.id) s.id AS journal_id, t.title
      FROM work w JOIN topics t ON t.id=w.topic_id AND t.deleted_at IS NULL
      CROSS JOIN LATERAL jsonb_array_elements(
          CASE WHEN jsonb_typeof(w.messages)='array' THEN w.messages ELSE '[]'::jsonb END
      ) AS item
      JOIN selected s ON coalesce(item->>'external_message_id',item->>'id')=s.remote_message_id
     WHERE w.agent_id=$5 AND w.messenger_connection_id=$1 AND w.deleted_at IS NULL
       AND (coalesce(nullif(item->>'room_external_id',''),nullif(w.message_group_id,''))=s.room_id
            OR (coalesce(nullif(item->>'room_external_id',''),nullif(w.message_group_id,'')) IS NULL
                AND NOT EXISTS (
                    SELECT FROM messenger_messages peer
                     WHERE peer.connection_id=$1 AND peer.deleted_at IS NULL
                       AND peer.remote_message_id=s.remote_message_id AND peer.room_id IS DISTINCT FROM s.room_id
                )))
     ORDER BY s.id,w.created_at DESC,w.id DESC
)
SELECT s.*, d.title AS detected_topic
  FROM selected s LEFT JOIN detected d ON d.journal_id=s.id
 ORDER BY s.created_at,s.id
