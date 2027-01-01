FROM messenger_interactions i JOIN work w ON w.id=CASE WHEN pg_input_is_valid(i.metadata->>'work_id','uuid')
    THEN (i.metadata->>'work_id')::uuid END AND i.metadata->'work_id'=to_jsonb(w.id)
JOIN messenger_messages p ON p.id=CASE WHEN pg_input_is_valid(i.prompt_message_id,'uuid')
    THEN i.prompt_message_id::uuid END AND p.id::text=i.prompt_message_id AND p.metadata->'native_goal_question'=to_jsonb(i.id)
WHERE i.status='PENDING' AND i.metadata ? ($1::text||'_source')
  AND NOT i.metadata ? ($1::text||'_answer') AND (i.expires_at IS NULL OR i.expires_at>clock_timestamp())
  AND ((i.kind='question' AND w.deleted_at IS NULL AND NOT w.cancel_requested AND w.status='EXEC'
    AND EXISTS (SELECT FROM work_attempts a WHERE a.work_id=w.id AND a.attempt_number=w.attempt_count
      AND a.status='CLAIMED' AND a.data->'pending_question'=to_jsonb(i.id)
      AND (w.data->'parked_question'=to_jsonb(i.id) OR w.lease_token=a.lease_token)))
  OR (i.kind='goal_referrer_question' AND w.status='DISPATCH' AND w.paused AND w.deleted_at IS NULL AND NOT w.cancel_requested
  AND w.data#>'{input_request,key}'=to_jsonb(i.id)))
