-- Discovery is advisory. Each scheduler locks and verifies its candidate
-- again before executing, including after a concurrent hold or cancellation.
WITH waiting AS NOT MATERIALIZED (
    SELECT id,attempt_count,paused,next_attempt_at,updated_at,data
    FROM public.work
    WHERE status='DISPATCH' AND lease_owner=$1 AND lease_token IS NULL
      AND NOT cancel_requested AND deleted_at IS NULL
)
SELECT ARRAY(
    SELECT id FROM waiting
    WHERE NOT paused AND next_attempt_at<=statement_timestamp() AND data ? 'native_dispatch_wait'
    ORDER BY next_attempt_at,id LIMIT 20
) AS deferred,
ARRAY(
    SELECT w.id FROM work w JOIN work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
    WHERE w.status='EXEC' AND w.lease_owner=$1 AND w.lease_token IS NULL AND w.data ? 'parked_question'
      AND NOT w.cancel_requested AND NOT w.paused AND w.deleted_at IS NULL
      AND a.status='CLAIMED' AND a.data ? 'question_answer'
      AND a.data->'pending_question'=w.data->'parked_question'
    ORDER BY w.updated_at,w.id
) AS questions,
ARRAY(
    SELECT w.id FROM waiting w
    JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
    WHERE $3 AND NOT w.paused AND a.status='WAITING_CHILDREN'
      AND a.worker_id=$1 AND a.finished_at IS NOT NULL
      AND a.data ? 'native_children' AND a.data ? 'native_external'
      AND (w.next_attempt_at IS NULL OR w.next_attempt_at<=statement_timestamp())
    ORDER BY w.updated_at,w.id LIMIT 32
) AS children,
ARRAY(
    SELECT w.id FROM waiting w
    JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
    WHERE $3 AND w.paused AND w.data->'pause_reasons'='["approval"]'::jsonb
      AND a.worker_id=$1 AND a.finished_at IS NOT NULL AND a.data ? 'native_external'
      AND a.status='WAITING_APPROVAL' AND a.data ? 'native_runtime_wait'
      AND a.data#>>'{agent_checkpoint,status}'='waiting_for_authorization'
      AND w.data->'authorization_requests'=a.data->'native_runtime_wait'
      AND (w.next_attempt_at IS NULL OR w.next_attempt_at<=statement_timestamp()
           OR NOT EXISTS(
               SELECT FROM public.service_action_authorizations r
               WHERE r.status='pending' AND a.data->'native_runtime_wait' ? r.id::text
           ))
    ORDER BY w.next_attempt_at NULLS FIRST,w.updated_at,w.id LIMIT 32
) AS remote,
-- Unrelated Work traffic must not reacquire every parked tool's permissions.
-- A committed answer, a missing request or expiry is immediately actionable.
-- The first pass, a partial page and the permission safety check use $5.
EXISTS(
    SELECT FROM waiting w WHERE w.paused AND w.data ? 'native_retry'
      AND w.data->'pause_reasons'='["approval"]'::jsonb
      AND ($5 OR NOT EXISTS(
          SELECT FROM public.service_action_authorizations r
          WHERE r.id=CASE WHEN pg_input_is_valid(w.data#>>'{authorization_requests,0}','uuid')
                          THEN (w.data#>>'{authorization_requests,0}')::uuid END
            AND r.status='pending' AND (r.expires_at IS NULL OR r.expires_at>statement_timestamp())
      ))
) AS approvals,
EXISTS(
    SELECT FROM waiting WHERE NOT paused AND data ? 'native_retry'
      AND next_attempt_at<=statement_timestamp()
) AS retries,
-- The plan worker also owns failed roots with an unfinished suffix.
-- Leave enrollment and exact child eligibility to the plan service.
EXISTS(
    SELECT FROM public.work w
    WHERE w.lease_owner=$1 AND w.deleted_at IS NULL
      AND (w.status='PLAN' OR (w.status='ERROR' AND (w.cancel_requested OR w.plan IS NOT NULL)))
      AND (w.lease_token IS NULL OR w.cancel_requested OR w.paused OR w.lease_token<>ALL($4::uuid[]))
) AS plans
