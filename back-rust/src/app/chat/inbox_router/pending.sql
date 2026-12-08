SELECT count(DISTINCT question.id), min(question.expires_at)
FROM public.messenger_users identity
JOIN public.messenger_room_users membership ON membership.user_id=identity.id AND NOT membership.archived
JOIN public.messenger_rooms room ON room.id=membership.room_id AND room.conversation_type='text' AND room.deleted_at IS NULL
JOIN public.connections account ON account.id=room.connection_id AND account.active
JOIN public.services service ON service.id=account.service_id AND service.code<>'mail' AND service.id=identity.service_id
JOIN public.messenger_interactions question ON question.connection_id=account.id AND question.service_id=service.id
  AND question.agent_id=account.agent_id AND question.room_id IN (room.id::text,room.external_id)
  AND (question.user_id IS NULL OR question.user_id=identity.external_id)
JOIN public.messenger_messages prompt ON prompt.messenger_room_id=room.id AND prompt.connection_id=account.id
  AND prompt.id::text=question.prompt_message_id AND prompt.direction='outbound' AND prompt.deleted_at IS NULL
  AND prompt.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
WHERE (identity.galaris_user_id=$1 OR (identity.galaris_user_id IS NULL AND service.code='chat'
          AND identity.external_id='user:' || $1::integer::text))
  AND NOT identity.is_ai AND identity.deleted_at IS NULL AND prompt.platform=ANY($2::text[])
  AND question.status='PENDING' AND (question.expires_at IS NULL OR question.expires_at>statement_timestamp())
  AND CASE question.kind
    WHEN 'remembered_permission' THEN $3
    WHEN 'tool_action_authorization' THEN $3
    WHEN 'mail_approval' THEN $4
    ELSE true
  END
