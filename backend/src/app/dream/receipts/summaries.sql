-- Subjects may contain a revision suffix or a non-UUID external identifier.
-- Cast only validated keys so indexed joins remain usable on a full page.
WITH receipts AS (
    SELECT r.*, CASE WHEN subject_key ~ '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$'
                     THEN subject_key::uuid END AS source_uuid
    FROM public.dream_receipts r
    CROSS JOIN LATERAL (
        SELECT CASE WHEN r.subject_kind IN ('work','work_outcome')
                    THEN split_part(r.subject_id, ':', 1) ELSE r.subject_id END AS subject_key
    ) k
    WHERE r.id = ANY($1::uuid[])
)
SELECT r.id, r.mechanism_key, r.subject_kind, r.subject_id, r.status, r.attempts,
       greatest(0, r.result_count) AS result_count, r.cost, r.created_at, r.updated_at, r.available_at,
       w.label AS work_label, w.status::text AS work_status, w.agent_id,
       CASE
         WHEN w.id IS NOT NULL THEN coalesce(nullif(left(w.objective,240),''),w.label)
         WHEN r.subject_kind = 'message' AND length(trim(m.text)) > 0 THEN left(m.text,240)
         WHEN r.subject_kind = 'conversation_round' THEN (
             SELECT left(input.text,240) FROM public.conversation_round_messages rm
             JOIN public.messenger_messages input ON input.id = rm.message_id
             WHERE rm.round_id = r.source_uuid AND rm.role = 'input'
               AND input.deleted_at IS NULL AND length(trim(input.text)) > 0
             ORDER BY rm.sequence, input.created_at, input.id LIMIT 1)
         WHEN r.subject_kind IN ('file_directory','file_fingerprint','file_thumbnail','attachment_thumbnail')
           AND jsonb_typeof(r.prepared_payload->'uri') = 'string' THEN left(r.prepared_payload->>'uri',240)
         WHEN r.subject_kind = 'attachment' AND jsonb_typeof(r.prepared_payload#>'{source,name}') = 'string'
           THEN left(r.prepared_payload#>>'{source,name}',240)
       END AS subject_preview
FROM receipts r
LEFT JOIN public.work w ON r.subject_kind IN ('work','work_outcome')
    AND w.id = r.source_uuid AND w.deleted_at IS NULL
LEFT JOIN public.messenger_messages m ON r.subject_kind = 'message'
    AND m.id = r.source_uuid AND m.deleted_at IS NULL
ORDER BY r.updated_at DESC, r.created_at DESC, r.id DESC
