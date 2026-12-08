WITH candidates AS (
    SELECT DISTINCT device.id AS subscription_id, device.user_id, message.id AS message_id, room.id AS room_id
    FROM public.messenger_messages message
    JOIN public.messenger_rooms room ON room.id=message.messenger_room_id AND room.connection_id=message.connection_id
    JOIN public.connections account ON account.id=room.connection_id
    JOIN public.services service ON service.id=account.service_id AND service.code='chat'
    JOIN public.messenger_room_users member ON member.room_id=room.id AND NOT member.muted
    JOIN public.messenger_users identity ON identity.id=member.user_id AND identity.service_id=service.id
      AND identity.deleted_at IS NULL AND NOT identity.is_ai
    JOIN public.chat_push_subscriptions device ON device.user_id=identity.galaris_user_id
      AND device.enabled AND (device.expiration_time IS NULL OR device.expiration_time>statement_timestamp())
    WHERE room.id=$1 AND message.id=$2 AND room.deleted_at IS NULL AND room.conversation_type='text'
      AND NOT (device.user_id=ANY($4::integer[]))
      AND message.platform='internal' AND (message.service_id=service.id OR message.service_id IS NULL)
      AND message.deleted_at IS NULL AND message.counts_as_unread
      AND message.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
      AND (member.read_through_position IS NULL OR member.read_through_position<message.journal_position)
      AND NOT EXISTS (SELECT FROM public.messenger_users sender WHERE sender.id=message.sender_messenger_user_id
                      AND sender.galaris_user_id=device.user_id)
)
INSERT INTO public.chat_push_deliveries (id,subscription_id,user_id,message_id,room_id,available_at)
SELECT gen_random_uuid(),subscription_id,user_id,message_id,room_id,statement_timestamp()+make_interval(secs=>$3)
FROM candidates ORDER BY subscription_id
ON CONFLICT(subscription_id,message_id) DO NOTHING
