WITH RECURSIVE rounds AS (
    /* visible rounds */
), linked AS (
    SELECT l.work_id AS id, r.topic_id
    FROM rounds r JOIN public.conversation_work_links l ON l.round_id=r.id
), tree(id) AS (
    SELECT w.id FROM public.work w JOIN linked l ON l.id=w.id WHERE w.deleted_at IS NULL
    UNION
    SELECT w.id FROM public.work w JOIN tree p ON w.parent_id=p.id OR w.source_work_id=p.id
    WHERE w.deleted_at IS NULL
)
