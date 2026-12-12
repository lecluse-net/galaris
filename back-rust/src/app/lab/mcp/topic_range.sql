WITH selected AS (
  SELECT m.*,count(*) OVER () AS total,row_number() OVER (ORDER BY created_at,id) AS pos,
         direction='outbound' AS sent
  FROM public.messenger_messages m
  WHERE m.connection_id=$1 AND m.deleted_at IS NULL AND m.created_at BETWEEN $3 AND $4
    AND (m.direction='outbound' OR m.user_id=$2) AND length(trim(m.text))>0
    AND m.room_id IN (SELECT room_id FROM public.messenger_messages
        WHERE connection_id=$1 AND direction='inbound' AND user_id=$2 AND deleted_at IS NULL)
  ORDER BY created_at,id LIMIT 500
), titles AS (
  SELECT DISTINCT ON (message->>'external_message_id') message->>'external_message_id' AS external_id,t.title
  FROM public.work w JOIN public.topics t ON t.id=w.topic_id
  CROSS JOIN LATERAL jsonb_array_elements(CASE WHEN jsonb_typeof(w.messages::jsonb)='array' THEN w.messages::jsonb ELSE '[]' END) message
  WHERE w.agent_id=$5 AND w.messenger_connection_id=$1 AND w.deleted_at IS NULL AND t.deleted_at IS NULL
    AND w.created_at BETWEEN $3::timestamptz-interval '1 day' AND $4::timestamptz+interval '1 day'
    AND message->>'external_message_id' IN (SELECT remote_message_id FROM selected)
  ORDER BY message->>'external_message_id',w.created_at DESC,w.id DESC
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
FROM selected m LEFT JOIN titles ON titles.external_id=m.remote_message_id
