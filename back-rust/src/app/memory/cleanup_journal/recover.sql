-- Old Rust prototypes used the Python queue. Transfer only exact
-- shape and digest matches. Compatible Python jobs are never rewritten.
WITH candidates AS MATERIALIZED (
    SELECT id,kind,idempotency_key,status,attempts,available_at,
           CASE WHEN kind='legacy_memory_forget' AND payload->>'provider_code'='native'
                    THEN payload->>'resource_id'
                WHEN kind='retired_memory_file_purge' THEN payload->>'file_id' END AS ref
    FROM public.memory_automation_jobs
    WHERE kind IN ('legacy_memory_forget','retired_memory_file_purge')
      AND status IN ('pending','running')
    FOR UPDATE
), verified AS MATERIALIZED (
    SELECT id,kind,ref::uuid AS resource_ref,attempts,available_at FROM candidates
    WHERE ref ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
      AND idempotency_key=encode(sha256(convert_to(kind ||
          CASE WHEN kind='legacy_memory_forget' THEN ':native:' ELSE ':' END || ref,'UTF8')),'hex')
), moved AS (
    INSERT INTO galaris_memory_runtime.storage_cleanup AS existing
        (id,kind,resource_ref,status,attempts,available_at,outcome,last_error)
    SELECT id,kind,resource_ref,CASE WHEN attempts>=8 THEN 'abandoned' ELSE 'pending' END,
           greatest(0,least(attempts,8)),available_at,
           CASE WHEN attempts>=8 THEN 'abandoned' END,
           CASE WHEN attempts>=8 THEN 'Cleanup attempt budget exhausted' END
    FROM verified
    ON CONFLICT (kind,resource_ref) DO UPDATE SET updated_at=existing.updated_at
    RETURNING kind,resource_ref
)
DELETE FROM public.memory_automation_jobs old USING verified,moved
  WHERE old.id=verified.id AND moved.kind=verified.kind AND moved.resource_ref=verified.resource_ref;
