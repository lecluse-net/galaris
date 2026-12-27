-- Only claim live and verifiable native projections.
-- The owning worker renews locked_at independently of provider progress.
-- Resolve each queued UUID once, before the expensive live-source predicates.
-- Otherwise a nested loop can repeat the conversion for every eligible item.
WITH candidates AS MATERIALIZED (
    SELECT q.id, q.xmin AS version, i.id AS item_id
    FROM public.memory_automation_jobs q
    JOIN public.memory_items i ON i.id = CASE
        WHEN pg_input_is_valid(q.payload->>'item_id','uuid') THEN (q.payload->>'item_id')::uuid END
    WHERE q.kind='semantic_index' AND ($4::uuid IS NULL OR q.id=$4)
      AND ((q.status='pending' AND q.available_at <= now() AND q.attempts < $1)
        OR (q.status='running' AND q.locked_at < now() - interval '5 minutes'))
      AND i.node_kind IN ('memory','document') AND i.deleted_at IS NULL
), next_job AS (
    SELECT j.id, j.status, j.payload, m.id AS item_id, m.owner_agent_id, m.owner_user_id,
           coalesce(d.content_hash,m.content_hash) AS content_hash, d.revision AS document_revision,
           d.document_media_type,d.document_summary_media_type,
           d.summary_content,coalesce(d.summary_content_hash,'') AS summary_hash,
           m.semantic_fingerprint, m.title, m.keywords, coalesce(d.content,m.content) AS content, m.search_text, m.media_type, m.managed_source_ref
    FROM candidates c
    -- Skip a job reclaimed or rescheduled since the candidate snapshot.
    JOIN public.memory_automation_jobs j ON j.id=c.id AND j.xmin=c.version
    JOIN public.memory_items m ON m.id=c.item_id
    LEFT JOIN (/* document sources */) d ON m.node_kind='document' AND m.id=d.id
    WHERE ((/* eligible projection */) OR (/* eligible document */))
      AND NOT EXISTS (
          SELECT FROM public.memory_automation_jobs sibling
          WHERE sibling.kind='semantic_index' AND sibling.status='running'
            AND sibling.locked_at >= now() - interval '5 minutes'
            AND sibling.payload->>'item_id'=m.id::text
      )
    ORDER BY j.available_at, j.created_at, j.id
    FOR UPDATE OF m, j SKIP LOCKED LIMIT 1
), claimed AS (
    UPDATE public.memory_automation_jobs job
    SET status='running', attempts=job.attempts+(n.status='pending')::integer,
        locked_at=clock_timestamp(),updated_at=now()
    FROM next_job n WHERE job.id=n.id
    RETURNING job.id, job.locked_at, job.attempts
)
SELECT job.*, n.status='running' AS reclaimed, n.item_id, n.owner_agent_id, n.owner_user_id, n.document_revision,
       n.document_media_type, n.document_summary_media_type, n.summary_content, n.summary_hash, n.content_hash, n.semantic_fingerprint,
       n.title, n.keywords, n.content, n.search_text, n.media_type, n.managed_source_ref,
       n.payload->'force' IS DISTINCT FROM 'true'::jsonb AND EXISTS (
           /* complete projection */
       ) AS complete
FROM claimed job JOIN next_job n ON n.id=job.id
