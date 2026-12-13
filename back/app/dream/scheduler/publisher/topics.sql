-- Direct reuse and automatic creation can restore a projection. Approval proposals cannot.
WITH candidates(kind,subject) AS (
    SELECT 'message',m.id FROM public.messenger_messages m
    WHERE m.deleted_at IS NULL AND m.messenger_room_id IS NOT NULL AND m.direction='inbound'
      AND length(trim(m.text))>0 AND m.topic_id IS NULL AND NOT m.topic_overridden
      AND NOT EXISTS (SELECT FROM public.messenger_rooms t
                      WHERE t.id=m.messenger_room_id AND t.deleted_at IS NULL AND t.topic_id IS NOT NULL)
      AND NOT EXISTS (SELECT FROM public.messenger_interactions i
                      WHERE i.connection_id=m.connection_id AND i.room_id=m.messenger_room_id::text
                        AND i.kind='topic_creation_approval'
                        AND ((i.status='PENDING' AND i.expires_at>now()) OR i.status='PROCESSING'))
    UNION ALL
    SELECT 'work',w.id FROM public.work w
    WHERE w.deleted_at IS NULL AND w.status IN ('SUCCESS','ERROR') AND w.topic_id IS NULL
      AND NOT EXISTS (SELECT FROM public.conversation_work_links l WHERE l.work_id=w.id)
)
SELECT count(*) FILTER (WHERE c.kind='message'),count(*) FILTER (WHERE c.kind='work')
FROM candidates c LEFT JOIN public.dream_receipts r
 ON r.mechanism_key='topic.classify_'||c.kind AND r.subject_kind=c.kind AND r.subject_id=c.subject::text
WHERE r.id IS NULL OR (r.status='success' AND
     (r.prepared_payload#>>'{decision,action}'='reuse' OR
      (r.prepared_payload#>>'{decision,action}'='create' AND r.prepared_payload->>'creation_mode'='auto')))
