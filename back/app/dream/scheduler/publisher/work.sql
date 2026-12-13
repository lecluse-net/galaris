SELECT count(*) FROM public.work w
LEFT JOIN public.dream_receipts r ON r.mechanism_key='memory.extract_work'
    AND r.subject_kind='work' AND r.subject_id=w.id::text
WHERE w.deleted_at IS NULL AND w.status='SUCCESS' AND w.data->>'objective_blocker' IS NULL
  AND w.agent_id IS NOT NULL AND w.topic_id IS NOT NULL
  AND (w.messenger_connection_id IS NULL OR w.ai OR w.requester_agent_id IS NOT NULL
       OR w.contact_memory_item_id IS NOT NULL)
  AND NOT EXISTS (SELECT FROM blocked WHERE id=w.id)
  AND (w.message_platform IS NULL OR w.message_platform NOT LIKE 'voice:%')
  AND NOT EXISTS (SELECT FROM public.dream_receipts t WHERE t.mechanism_key='topic.classify_work'
                  AND t.subject_kind='work' AND t.subject_id=w.id::text AND t.status IN ('running','retry'))
