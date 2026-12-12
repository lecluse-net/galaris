WITH selected AS (
    SELECT m.id, m.remote_message_id, m.messenger_user_id, m.messenger_room_id,
           m.direction='outbound' AS outbound, m.text, m.created_at, count(*) OVER () AS total
      FROM messenger_messages m
     WHERE m.connection_id=$1 AND m.deleted_at IS NULL
       AND m.room_id IN (
           SELECT room_id FROM messenger_messages
            WHERE connection_id=$1 AND direction='inbound' AND user_id=$2 AND deleted_at IS NULL
       )
       AND (m.direction='outbound' OR m.user_id=$2)
       AND m.created_at BETWEEN $3 AND $4 AND trim(m.text)<>''
     ORDER BY m.created_at,m.id LIMIT 500
), detected AS (
    SELECT DISTINCT ON (message_key) message_key, t.title
      FROM work w JOIN topics t ON t.id=w.topic_id AND t.deleted_at IS NULL
      CROSS JOIN LATERAL jsonb_array_elements(
          CASE WHEN jsonb_typeof(w.messages)='array' THEN w.messages ELSE '[]'::jsonb END
      ) AS item
      CROSS JOIN LATERAL (SELECT coalesce(item->>'external_message_id',item->>'id') AS message_key) k
     WHERE w.agent_id=$5 AND w.messenger_connection_id=$1 AND w.deleted_at IS NULL
       AND w.created_at BETWEEN $3::timestamptz - interval '24 hours' AND $4::timestamptz + interval '24 hours'
       AND message_key IN (SELECT remote_message_id FROM selected)
     ORDER BY message_key,w.created_at DESC
)
SELECT s.*, d.title AS detected_topic
  FROM selected s LEFT JOIN detected d ON d.message_key=s.remote_message_id
 ORDER BY s.created_at,s.id
