-- HTTP imports preserve journal references. MCP receives local placeholders.
WITH target AS (
  SELECT m.*,c.agent_id FROM messenger_messages m JOIN connections c ON c.id=m.connection_id JOIN agents a ON a.id=c.agent_id
  WHERE m.id=$1 AND ($2::boolean OR c.active) AND a.deleted_at IS NULL AND m.deleted_at IS NULL
    AND m.room_id IS NOT NULL AND length(trim(m.text))>0 FOR SHARE OF m,c,a
), recent AS (
  SELECT m.*,t.agent_id,m.direction='outbound' AS sent FROM target t
  JOIN messenger_messages m ON m.connection_id=t.connection_id AND m.room_id=t.room_id
  WHERE m.deleted_at IS NULL AND (m.created_at,m.id)<=(t.created_at,t.id)
  ORDER BY m.created_at DESC,m.id DESC LIMIT 11 FOR SHARE OF m
), previous AS (
  SELECT w.id,w.label,w.created_at,p.title,p.description,p.keywords
  FROM target t JOIN work w ON w.messenger_connection_id=t.connection_id AND w.message_group_id=t.room_id
  JOIN topics p ON p.id=w.topic_id WHERE w.deleted_at IS NULL AND p.deleted_at IS NULL AND w.created_at<t.created_at
  ORDER BY w.created_at DESC,w.id DESC LIMIT 10 FOR SHARE OF w,p
), selected AS (
  SELECT r.*,row_number() OVER (ORDER BY created_at,id) AS pos FROM
   (SELECT * FROM recent ORDER BY created_at DESC,id DESC LIMIT 10) r
)
SELECT jsonb_build_object('platform',t.platform,'room_id',t.room_id,'connection_id',t.connection_id,
 'history_truncated',(SELECT count(*)>10 FROM recent),
 'previous_topics',coalesce((SELECT jsonb_agg(jsonb_build_object('work_uri','galaris://work/'||id,
 'work_label',label,'topic_title',title,'topic_description',description,'topic_keywords',keywords,
 CASE WHEN $2 THEN 'work_created_at' ELSE 'created_at' END,created_at) ORDER BY created_at DESC,id DESC) FROM previous),'[]'),
 'messages',(SELECT jsonb_agg((CASE WHEN $2 THEN jsonb_build_object('remote_message_id',m.remote_message_id)
                            ELSE '{}'::jsonb END) || jsonb_build_object(
 'journal_message_id',m.id,'direction',m.direction,'created_at',m.created_at,
 'attachment_count',jsonb_array_length(coalesce(m.attachments::jsonb,'[]')),
 'message',jsonb_build_object(
   'messenger_message_id',m.id,'external_message_id',CASE WHEN $2 THEN m.remote_message_id ELSE 'message-'||pos END,
   'platform','lab','service_id',null,'service_code','',
   'sender_id',messenger_user_id,'sender_external_id',CASE WHEN sent THEN 'assistant' ELSE 'human' END,
   'sender_display_name','','sender_contact_id',null,'sender_contact_label',null,'sender_agent_id',CASE WHEN sent THEN m.agent_id END,
   'sender_is_ai',sent,'recipient_id',null,'recipient_external_id','','room_id',messenger_room_id,'room_external_id','exchange',
   'room_kind','group','text',m.text,'resource_uris','[]'::jsonb,'file_ids','[]'::jsonb,'attachments','[]'::jsonb,
   'reply_to_external_id',CASE WHEN $2 THEN m.reply_to END,'timestamp',trunc(extract(epoch FROM created_at))::bigint)) ORDER BY pos) FROM selected m)) FROM target t
