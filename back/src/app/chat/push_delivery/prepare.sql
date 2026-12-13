SELECT d.user_id,d.room_id,d.message_id,c.agent_id,room.label,sender.display_name AS sender,
       message.text,member.show_preview,device.endpoint_encrypted,device.p256dh_encrypted,device.auth_encrypted
FROM public.chat_push_deliveries d
JOIN public.chat_push_subscriptions device ON device.id=d.subscription_id AND device.user_id=d.user_id
JOIN public.messenger_rooms room ON room.id=d.room_id
JOIN public.connections c ON c.id=room.connection_id
JOIN public.services service ON service.id=c.service_id AND service.code='chat'
JOIN public.messenger_messages message ON message.id=d.message_id AND message.messenger_room_id=room.id
  AND message.connection_id=room.connection_id AND (message.service_id=service.id OR message.service_id IS NULL)
LEFT JOIN public.messenger_users sender ON sender.id=message.sender_messenger_user_id AND sender.service_id=service.id
CROSS JOIN LATERAL (
    SELECT count(*) FILTER (WHERE NOT muted) AS unmuted,
           bool_and(show_last_message) FILTER (WHERE NOT muted) AS show_preview,
           bool_or(read_through_position>=message.journal_position) FILTER (WHERE NOT muted) AS already_read,
           bool_or(id=message.sender_messenger_user_id) AS is_author
    FROM (
        SELECT viewer.id,m.muted,m.read_through_position,m.show_last_message
        FROM public.messenger_room_users m JOIN public.messenger_users viewer ON viewer.id=m.user_id
        WHERE m.room_id=room.id AND viewer.service_id=service.id AND viewer.galaris_user_id=d.user_id
          AND NOT viewer.is_ai AND viewer.deleted_at IS NULL
        ORDER BY viewer.id FOR SHARE OF viewer,m
    ) AS membership
) AS member
WHERE d.id=$1 AND d.attempts=$2 AND d.locked_at=$3 AND d.status='sending'
  AND d.locked_at>statement_timestamp()-interval '5 minutes'
  AND device.enabled AND (device.expiration_time IS NULL OR device.expiration_time>statement_timestamp())
  AND room.deleted_at IS NULL AND room.conversation_type='text' AND message.platform='internal'
  AND message.deleted_at IS NULL AND message.counts_as_unread
  AND message.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
  AND member.unmuted>0 AND NOT coalesce(member.already_read,false) AND NOT coalesce(member.is_author,false)
FOR UPDATE OF d FOR NO KEY UPDATE OF device FOR SHARE OF room,c,service,message
