SELECT i.id,i.created_at,
       CASE WHEN pg_input_is_valid(c.data#>>'{awaiting_reply,next_action_at}','timestamp with time zone')
         THEN (c.data#>>'{awaiting_reply,next_action_at}')::timestamptz END AS due_at
FROM public.messenger_interactions i JOIN public.work c ON c.id=CASE WHEN pg_input_is_valid(i.metadata->>'await_work_id','uuid')
    THEN (i.metadata->>'await_work_id')::uuid END AND c.id::text=i.metadata->>'await_work_id'
WHERE i.kind='goal_referrer_question' AND i.status='PENDING' AND i.metadata ? 'native_referrer'
  AND NOT (i.metadata ?| ARRAY['matrix_delivery','matrix_answer','telegram_delivery','telegram_answer',
     'whatsapp_delivery','whatsapp_answer','nextcloud_talk_delivery','nextcloud_talk_answer','one_bot_delivery','one_bot_answer'])
  AND c.status='DISPATCH' AND c.paused AND c.deleted_at IS NULL
