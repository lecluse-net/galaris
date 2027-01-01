-- Read the Work and its live coordination children in the same statement.
SELECT w.id,
       jsonb_build_object(
           'status', w.status, 'agent_id', w.agent_id,
           'last_error', nullif(w.last_error, ''),
           'lease_expires_at', w.lease_expires_at, 'next_attempt_at', w.next_attempt_at,
           'updated_at', coalesce(w.updated_at, w.created_at)
       ),
       jsonb_build_object(
           'phase', w.status, '_leased', w.lease_token IS NOT NULL, '_paused', w.paused,
           '_reasons', w.data->'pause_reasons', '_clarifications', w.data->'clarification_questions',
           '_own_wait', w.data->'awaiting_reply',
           '_question', w.status='EXEC' AND NOT w.cancel_requested AND EXISTS (
               SELECT FROM public.work_attempts a WHERE a.work_id=w.id AND a.attempt_number=w.attempt_count
                 AND a.status='CLAIMED' AND (a.lease_token=w.lease_token OR w.data->'parked_question'=a.data->'pending_question')
                 AND a.data ? 'pending_question' AND NOT a.data ? 'question_answer'
           ),
           '_approval', w.status='EXEC' AND NOT w.cancel_requested AND EXISTS (
               SELECT FROM public.work_attempts a WHERE a.work_id=w.id AND a.attempt_number=w.attempt_count
                 AND a.status='CLAIMED' AND a.finished_at IS NULL AND a.lease_token=w.lease_token
                 AND coalesce(a.data#>'{runtime_activity,approval}'='true'::jsonb,
                   a.data#>>'{native_wait,request_id}' IS NOT NULL)
           ),
           '_operations', jsonb_build_object(
               'id', w.id, 'agent_id', w.agent_id,
               'objective', CASE WHEN w.data ? 'awaiting_reply' THEN w.objective END,
               'resolved_by', w.data->'resolved_by_work_id',
               'children', (
                   SELECT jsonb_agg(jsonb_build_object(
                       'id', c.id, 'agent_id', c.agent_id, 'objective', c.objective,
                       'delegated', c.data->'delegated', 'marker', c.data->'awaiting_reply',
                       'resolved_by', c.data->'resolved_by_work_id'
                   ) ORDER BY c.created_at, c.id)
                   FROM public.work c
                   WHERE c.parent_id = w.id AND c.deleted_at IS NULL
                     AND c.status NOT IN ('SUCCESS', 'ERROR')
                     AND (c.data ? 'awaiting_reply' OR c.data->'delegated' = 'true'::jsonb)
               )
           )
       )
FROM public.work w
WHERE w.id = ANY($1) AND w.deleted_at IS NULL
