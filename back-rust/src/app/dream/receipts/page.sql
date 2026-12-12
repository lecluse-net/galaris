WITH matched AS MATERIALIZED (
    SELECT r.id, r.updated_at, r.created_at
    FROM public.dream_receipts r
    WHERE ($1::text IS NULL OR r.status = $1)
      AND ($2::boolean IS NULL OR (r.status = 'running') = $2)
      AND ($3::date IS NULL OR r.created_at >= ($3::date::timestamp AT TIME ZONE 'UTC'))
      AND ($4::date IS NULL OR r.created_at < (($4::date + 1)::timestamp AT TIME ZONE 'UTC'))
      AND ($5::text IS NULL OR r.mechanism_key = $5)
      AND ($6::text IS NULL OR r.mechanism_key ILIKE $6 OR r.subject_id ILIKE $6
        OR (r.subject_kind IN ('work','work_outcome') AND EXISTS (
            SELECT FROM public.work w
            WHERE w.deleted_at IS NULL AND w.id::text = split_part(r.subject_id, ':', 1)
              AND (w.label ILIKE $6 OR w.objective ILIKE $6)))
        OR (r.subject_kind = 'conversation_round' AND EXISTS (
            SELECT FROM public.conversation_round_messages rm
            JOIN public.messenger_messages m ON m.id = rm.message_id AND m.deleted_at IS NULL
            WHERE rm.role = 'input' AND rm.round_id::text = r.subject_id AND m.text ILIKE $6))
        OR (r.subject_kind = 'message' AND EXISTS (
            SELECT FROM public.messenger_messages m
            WHERE m.deleted_at IS NULL AND m.id::text = r.subject_id AND m.text ILIKE $6)))
)
SELECT count(*), ARRAY(
    SELECT id FROM matched ORDER BY updated_at DESC, created_at DESC, id DESC
    OFFSET $7 LIMIT $8
) FROM matched
