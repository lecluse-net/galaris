WITH selected AS (
  SELECT m.*,count(*) OVER () AS total,row_number() OVER (ORDER BY created_at,id) AS pos,
         direction='outbound' AS sent
  FROM public.messenger_messages m
  WHERE m.connection_id=$1 AND m.deleted_at IS NULL AND m.created_at BETWEEN $3 AND $4
    AND (m.direction='outbound' OR m.user_id=$2) AND length(trim(m.text))>0
    AND m.room_id IN (SELECT room_id FROM public.messenger_messages
        WHERE connection_id=$1 AND direction='inbound' AND user_id=$2 AND deleted_at IS NULL)
  ORDER BY created_at,id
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
SELECT coalesce(max(total),0),coalesce(jsonb_agg(jsonb_build_object(
 'journal_message_id',m.id,'role',CASE WHEN sent THEN 'assistant' ELSE 'human' END,'occurred_at',created_at,
 'detected_topic',title,'message',jsonb_build_object(
   'messenger_message_id',m.id,'external_message_id','message-'||pos,'platform','lab','service_id',null,'service_code','',
   'sender_id',messenger_user_id,'sender_external_id',CASE WHEN sent THEN 'assistant' ELSE 'human' END,
   'sender_display_name','','sender_contact_id',null,'sender_contact_label',null,'sender_agent_id',CASE WHEN sent THEN $5 END,
   'sender_is_ai',sent,'recipient_id',null,'recipient_external_id','','room_id',messenger_room_id,'room_external_id','exchange',
   'room_kind','group','text',m.text,'resource_uris','[]'::jsonb,'file_ids','[]'::jsonb,'attachments','[]'::jsonb,
   'reply_to_external_id',null,'timestamp',trunc(extract(epoch FROM created_at))::bigint)) ORDER BY pos),'[]')
FROM selected m LEFT JOIN detected ON detected.journal_id=m.id
