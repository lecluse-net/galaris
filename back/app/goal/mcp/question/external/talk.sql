FROM messenger_interactions i JOIN work w ON w.id=CASE WHEN pg_input_is_valid(i.metadata->>'work_id','uuid')
    THEN (i.metadata->>'work_id')::uuid END AND i.metadata->'work_id'=to_jsonb(w.id)
JOIN messenger_messages p ON p.id=CASE WHEN pg_input_is_valid(i.prompt_message_id,'uuid')
    THEN i.prompt_message_id::uuid END AND p.id::text=i.prompt_message_id AND p.metadata->'native_goal_question'=to_jsonb(i.id)
WHERE i.kind='goal_referrer_question' AND i.status='PENDING' AND i.metadata ? 'nextcloud_talk_source'
  AND NOT i.metadata ? 'nextcloud_talk_answer' AND (i.expires_at IS NULL OR i.expires_at>clock_timestamp())
  AND w.status='DISPATCH' AND w.paused AND w.deleted_at IS NULL AND NOT w.cancel_requested
  AND w.data#>'{input_request,key}'=to_jsonb(i.id)
