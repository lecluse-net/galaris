FROM public.messenger_interactions i JOIN public.work w ON w.id=CASE WHEN pg_input_is_valid(i.metadata->>'work_id','uuid')
    THEN (i.metadata->>'work_id')::uuid END AND i.metadata->'work_id'=to_jsonb(w.id)
JOIN public.work c ON (i.kind='question' AND c.id=w.id) OR (i.kind='goal_referrer_question' AND c.id=CASE WHEN pg_input_is_valid(i.metadata->>'await_work_id','uuid')
    THEN (i.metadata->>'await_work_id')::uuid END AND i.metadata->'await_work_id'=to_jsonb(c.id) AND c.parent_id=w.id AND c.source_work_id=w.id)
WHERE c.message_platform =ANY($1::text[]) AND i.status='PENDING' AND i.metadata ? (c.message_platform||'_source')
  AND i.metadata ?| ARRAY[c.message_platform||'_delivery',c.message_platform||'_answer'] AND (i.expires_at IS NULL OR i.expires_at>clock_timestamp())
  AND ((i.kind='question' AND w.deleted_at IS NULL AND NOT w.cancel_requested AND w.status='EXEC'
    AND EXISTS (SELECT FROM work_attempts a WHERE a.work_id=w.id AND a.attempt_number=w.attempt_count
      AND a.status='CLAIMED' AND a.data->'pending_question'=to_jsonb(i.id)
      AND (w.data->'parked_question'=to_jsonb(i.id) OR w.lease_token=a.lease_token)))
  OR (i.kind='goal_referrer_question' AND w.status='DISPATCH' AND w.paused AND w.lease_token IS NULL AND w.deleted_at IS NULL
  AND c.status='DISPATCH' AND c.paused AND c.deleted_at IS NULL
  AND w.data#>'{input_request,key}'=to_jsonb(i.id) AND c.message_group_id=i.room_id))
