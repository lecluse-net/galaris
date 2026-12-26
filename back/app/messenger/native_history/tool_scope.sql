FROM public.messenger_messages m JOIN public.messenger_users u ON u.id=m.sender_messenger_user_id AND u.deleted_at IS NULL
WHERE m.messenger_room_id=$1 AND m.connection_id=$2 AND m.service_id=$3 AND m.platform='internal'
 AND m.deleted_at IS NULL
 AND ((m.direction='inbound' AND m.status='admitted' AND u.id=$4)
   OR (m.direction='outbound' AND m.status IN ('accepted','sent') AND u.id=$5))
 AND m.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
 AND NOT EXISTS(SELECT FROM public.deep_submissions d WHERE d.message_id=m.id AND d.state='toggle')
