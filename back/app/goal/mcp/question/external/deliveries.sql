FROM public.messenger_interactions i JOIN public.work w ON w.id=CASE WHEN pg_input_is_valid(i.metadata->>'work_id','uuid')
    THEN (i.metadata->>'work_id')::uuid END AND i.metadata->'work_id'=to_jsonb(w.id)
JOIN public.work c ON c.id=CASE WHEN pg_input_is_valid(i.metadata->>'await_work_id','uuid')
    THEN (i.metadata->>'await_work_id')::uuid END AND i.metadata->'await_work_id'=to_jsonb(c.id) AND c.parent_id=w.id AND c.source_work_id=w.id
WHERE i.kind='goal_referrer_question' AND i.status='PENDING' AND i.metadata ? (c.message_platform||'_source')
  AND i.metadata ?| ARRAY[c.message_platform||'_delivery',c.message_platform||'_answer'] AND (i.expires_at IS NULL OR i.expires_at>clock_timestamp())
  AND w.status='DISPATCH' AND w.paused AND w.lease_token IS NULL AND w.deleted_at IS NULL
  AND c.status='DISPATCH' AND c.paused AND c.deleted_at IS NULL
  AND c.message_platform IN ('matrix','telegram','whatsapp','nextcloud_talk','one_bot')
  AND w.data#>'{input_request,key}'=to_jsonb(i.id) AND c.message_group_id=i.room_id
