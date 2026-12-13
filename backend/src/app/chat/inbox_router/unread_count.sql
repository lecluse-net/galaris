SELECT count(DISTINCT message.id)
FROM public.messenger_users identity
JOIN public.messenger_room_users membership ON membership.user_id=identity.id AND NOT membership.archived
JOIN public.messenger_rooms room ON room.id=membership.room_id AND room.conversation_type='text' AND room.deleted_at IS NULL
JOIN public.connections account ON account.id=room.connection_id
JOIN public.services service ON service.id=account.service_id AND service.code='chat' AND service.id=identity.service_id
JOIN public.messenger_messages message ON message.messenger_room_id=room.id AND message.connection_id=room.connection_id
WHERE identity.galaris_user_id=$1 AND NOT identity.is_ai AND identity.deleted_at IS NULL
  AND message.platform='internal' AND (message.service_id=service.id OR message.service_id IS NULL)
  AND message.deleted_at IS NULL AND message.counts_as_unread
  AND message.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
  AND message.journal_position>coalesce(membership.read_through_position,0)
  AND message.sender_messenger_user_id IS DISTINCT FROM membership.user_id
