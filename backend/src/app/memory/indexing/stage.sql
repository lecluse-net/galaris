WITH repairs AS MATERIALIZED (
    SELECT * FROM jsonb_to_recordset($1)
        AS r(item_id uuid, fingerprint text, job_id uuid, job_key text)
), revisions AS (
    UPDATE public.memory_items m SET semantic_fingerprint=r.fingerprint
    FROM repairs r WHERE m.id=r.item_id AND m.semantic_fingerprint IS DISTINCT FROM r.fingerprint
)
INSERT INTO public.memory_automation_jobs AS job(id, kind, idempotency_key, payload)
SELECT r.job_id, 'semantic_index', r.job_key, jsonb_build_object(
    'item_id', r.item_id, 'source_fingerprint', r.fingerprint, 'model_key', $2::text, 'force', $3::boolean
)
FROM repairs r
WHERE $3 OR NOT EXISTS (
   SELECT FROM public.memory_automation_jobs active
   WHERE active.kind='semantic_index' AND active.status IN ('pending','running')
     AND active.payload->>'item_id'=r.item_id::text
)
ON CONFLICT(idempotency_key) DO UPDATE
    SET status='pending', attempts=0, available_at=now(), locked_at=NULL,
        last_error=NULL, updated_at=now(), payload=excluded.payload
    WHERE job.kind='semantic_index' AND (job.status='success' OR ($3 AND job.status<>'running'))
