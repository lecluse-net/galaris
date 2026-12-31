-- Only a completed local policy decision or one retryable scheduler lease
-- timeout is recognized. Refuse all provider failures and partially recorded
-- execution identities, even when the Work itself no longer carries them.
SELECT a.id,
    COALESCE(a.attempt_number=1 AND a.phase='CREATE' AND a.status='SUCCESS'
       AND a.finished_at IS NOT NULL AND NOT a.retryable AND a.error IS NULL
       AND a.cost=0 AND a.worker_id ~ '^[^:]+:[0-9]+:[0-9a-f]{8}$'
       AND a.data->'base_cost'='0'::jsonb AND jsonb_typeof(a.data->'priority')='number'
       AND a.data-ARRAY['base_cost','priority','claimed_at']='{}'::jsonb,false),
    COALESCE(a.attempt_number=w.attempt_count AND a.phase=w.status::text
       AND a.status='RETRY' AND a.finished_at IS NOT NULL AND a.retryable
       AND a.cost=0 AND a.worker_id ~ '^[^:]+:[0-9]+:[0-9a-f]{8}$'
       AND a.error=w.last_error AND w.next_attempt_at IS NOT NULL
       AND a.error='TimeoutError: Scheduler lease expired before the action completed.'
       AND jsonb_typeof(a.data->'priority')='number'
       AND a.data-ARRAY['priority','claimed_at']=jsonb_build_object(
            'base_cost',0,'network_failure',false,'harness_failure',
            jsonb_build_object('code','timeout','message',a.error,'retry','reconcile','effects','possible')),false)
FROM public.work_attempts a JOIN public.work w ON w.id=a.work_id
WHERE a.work_id=$1 ORDER BY a.attempt_number LIMIT 3 FOR UPDATE OF a
